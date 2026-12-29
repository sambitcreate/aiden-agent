//! Canonical V2 subagent run store, two-phase V1->V2 migration, dispatcher, and production
//! lifecycle selector (`subagent-run-store-v2-core.ts`, `subagent-run-store-v2-migration.ts`,
//! `subagent-run-store-dispatcher.ts`, `subagent-run-store-production.ts`).

mod restart;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use crate::authority_v2::{SubagentAuthorityV2, subagent_authority_digest_v2};
use crate::effect_v2::{
    DurableSubagentApprovalStateV2, DurableSubagentApprovalV2, DurableSubagentEffectKindV2,
    DurableSubagentEffectOwnerV2, DurableSubagentEffectStateV2, DurableSubagentEffectV2, MAX_DURABLE_SUBAGENT_EFFECTS,
    McpToolCallNotSentError, durable_subagent_effect_records_match_v2, is_durable_subagent_effect_terminal_v2,
    parse_durable_subagent_effect_owner_v2, parse_finish_durable_subagent_effect_v2_input,
    parse_prepare_durable_subagent_effect_v2_input, project_durable_subagent_effect_activity_v1,
    subagent_effect_evidence_digest_v2,
};

/// TS run-store-v2-core parses every effect entry point's `value: unknown` with the effect_v2
/// parsers; typed Rust inputs take the same wire round trip so the same bounds apply.
fn reparse_effect_input<T: serde::Serialize, U>(input: &T, parse: fn(&serde_json::Value) -> Option<U>) -> Option<U> {
    serde_json::to_value(input).ok().as_ref().and_then(parse)
}

fn parse_effect_owner(owner: &DurableSubagentEffectOwnerV2) -> Result<(), SubagentRunStoreError> {
    reparse_effect_input(owner, parse_durable_subagent_effect_owner_v2)
        .map(drop)
        .ok_or_else(|| SubagentRunStoreError("Invalid durable subagent V2 effect owner.".to_owned()))
}
use crate::feature_flag::subagent_v2_enabled;
use crate::run_store_core::{
    MAX_STORED_SUBAGENT_RUNS, MAX_SUBAGENT_CHAT_TOMBSTONES, PendingChatDeletionStore, StorageFactory,
    SubagentRunStoreError, SubagentRunStoreV1, SubagentRunStoreV1Options, assert_unique_json_object_keys,
    parse_subagent_run_database_v1_for_migration,
};
use crate::run_store_io::{
    MAX_SUBAGENT_RUN_STORE_BYTES, NativeSubagentRunStoreStorage, SubagentRunStoreFailure, SubagentRunStoreReadResult,
    SubagentRunStoreStatResult, SubagentRunStoreStorage, is_subagent_run_store_generation,
};
use crate::safe_text::{is_safe_subagent_identifier, sanitize_subagent_text};
use crate::stored_text::{
    filter_saved_background_run, filter_saved_database, filter_saved_manifest, filter_saved_run, saved_as_main_reads_it,
};
use crate::wire::{
    SubagentAcceptanceStatus, SubagentContextModeV2, SubagentEffectActivityV1, SubagentExecutionModeV2,
    SubagentRunSnapshot, SubagentRunSnapshotV1, SubagentRunSnapshotV2, SubagentRunState, SubagentRunStateV2,
    parse_subagent_run_snapshot_v2, project_subagent_run_snapshot_to_v1, same_subagent_run_snapshot_identity_v2,
    subagent_acceptance_status_progresses, subagent_run_snapshot_progresses, subagent_run_snapshot_progresses_v2,
    validate_subagent_run_snapshot_v2,
};

/// TS store fence: `subagentRunSnapshotProgresses` (terminal snapshots change only by a worktree
/// summary advance; counters, milestones, usage and workflow meta are monotonic) on top of the
/// V2 identity/transition checks.
fn v2_store_snapshot_progresses(current: &SubagentRunSnapshotV2, next: &SubagentRunSnapshotV2) -> bool {
    subagent_run_snapshot_progresses_v2(current, next)
        && subagent_run_snapshot_progresses(
            &SubagentRunSnapshot::V2(Box::new(current.clone())),
            &SubagentRunSnapshot::V2(Box::new(next.clone())),
        )
}

pub const SUBAGENT_RUN_STORE_V2_VERSION: u8 = 2;
pub const SUBAGENT_RUNS_V1_DIRECTORY: &str = "subagent-runs";
pub const SUBAGENT_RUNS_V2_DIRECTORY: &str = "subagent-runs-v2";
pub const MAX_BACKGROUND_EVENTS_V2: usize = 128;
pub const MAX_BACKGROUND_STEERS_V2: usize = 16;
pub const MAX_BACKGROUND_WAITS_V2: usize = 64;
pub const MAX_BACKGROUND_WAIT_MS_V2: u64 = 30_000;
pub const MAX_BACKGROUND_STEER_CHARS_V2: usize = 8_000;
pub const MAX_BACKGROUND_TASK_PREVIEW_CHARS_V2: usize = 240;
pub const MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2: usize = 8_000;
pub const MAX_SUBAGENT_ACCEPTANCE_RECORDS: usize = 512;
/// The most Electron reads: it refuses a file with more (`subagent-run-store-v2-core.ts:509`).
pub const MAX_STORED_WORKFLOW_RUNS_V2: usize = 64;
pub const WORKFLOW_AUTO_RESUME_SCAN_LIMIT: usize = 50;
pub const DEFAULT_WORKFLOW_CLAIM_TTL_MS: i64 = 5 * 60 * 1_000;
const MAX_NATIVE_GENERATION_CONFLICT_RETRIES: usize = 1;
const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

fn sha256_hex_bytes(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_valid_custom_agent_slug(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && (value.as_bytes()[0].is_ascii_lowercase() || value.as_bytes()[0].is_ascii_digit())
        && value.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// Migration source kind (`"missing"` or `"v1"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MigrationSourceV2 {
    Missing,
    V1,
}

/// Migration commit status (`"prepared"` or `"committed"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MigrationStatusV2 {
    Prepared,
    Committed,
}

/// Migration metadata stored inside the V2 database (`SubagentRunMigrationV2`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentRunMigrationV2 {
    pub status: MigrationStatusV2,
    pub adapter_version: u8,
    pub source: MigrationSourceV2,
    pub source_generation: String,
    pub source_sha256: String,
    pub migrated_at: i64,
}

/// Checkpoint representing the frozen V1 store state (`SubagentRunStoreV1CheckpointV2`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentRunStoreV1CheckpointV2 {
    pub source: MigrationSourceV2,
    pub source_generation: String,
    pub source_sha256: String,
}

/// Structured output terminal status (`SubagentStructuredOutputStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentStructuredOutputStatus {
    /// TS `"valid"` (`SUBAGENT_STRUCTURED_OUTPUT_STATUSES`); older Rust records said `"validated"`.
    #[serde(rename = "valid", alias = "validated")]
    Validated,
    Missing,
    Invalid,
    Rejected,
}

/// Private run manifest provenance (`"v1_import"` or `"v2_native"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentManifestProvenanceV2 {
    V1Import,
    V2Native,
}

/// Private run manifest stored alongside each V2 snapshot (`MutableSubagentPrivateRunManifestV2`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentPrivateRunManifestV2 {
    pub version: u8,
    pub provenance: SubagentManifestProvenanceV2,
    pub run_id: String,
    pub generation_id: String,
    pub child_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub task: String,
    pub reusable_authority: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authority: Option<SubagentAuthorityV2>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_schema_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structured_output_status: Option<SubagentStructuredOutputStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acceptance_policy_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acceptance_status: Option<SubagentAcceptanceStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_agent_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_agent_digest: Option<String>,
}

impl SubagentPrivateRunManifestV2 {
    pub fn v1_import_for(snapshot: &SubagentRunSnapshotV2) -> Self {
        Self {
            version: SUBAGENT_RUN_STORE_V2_VERSION,
            provenance: SubagentManifestProvenanceV2::V1Import,
            run_id: snapshot.run_id.clone(),
            generation_id: snapshot.generation_id.clone(),
            child_id: snapshot.child_id.clone(),
            chat_id: snapshot.chat_id.clone(),
            workspace_id: snapshot.workspace_id.clone(),
            task: snapshot.task_preview.clone(),
            reusable_authority: false,
            authority: None,
            output_schema_digest: None,
            structured_output_status: None,
            acceptance_policy_digest: None,
            acceptance_status: None,
            custom_agent_name: None,
            custom_agent_digest: None,
        }
    }

    pub fn v2_native(
        run_id: impl Into<String>,
        generation_id: impl Into<String>,
        child_id: impl Into<String>,
        chat_id: impl Into<String>,
        workspace_id: impl Into<String>,
        task: impl Into<String>,
        authority: SubagentAuthorityV2,
    ) -> Self {
        Self {
            version: SUBAGENT_RUN_STORE_V2_VERSION,
            provenance: SubagentManifestProvenanceV2::V2Native,
            run_id: run_id.into(),
            generation_id: generation_id.into(),
            child_id: child_id.into(),
            chat_id: chat_id.into(),
            workspace_id: workspace_id.into(),
            task: task.into(),
            reusable_authority: false,
            authority: Some(authority),
            output_schema_digest: None,
            structured_output_status: None,
            acceptance_policy_digest: None,
            acceptance_status: None,
            custom_agent_name: None,
            custom_agent_digest: None,
        }
    }
}

/// Background lifecycle event kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundSubagentEventKindV2 {
    Accepted,
    Transition,
    Wait,
    Steer,
    StopRequested,
    Reconciled,
}

/// Single event entry in a private background lifecycle record.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundSubagentEventV2 {
    pub sequence: u32,
    pub at: i64,
    pub kind: BackgroundSubagentEventKindV2,
    pub state: SubagentRunStateV2,
}

/// Single queued steering instruction for a background subagent.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundSubagentSteerV2 {
    pub sequence: u32,
    pub at: i64,
    pub instruction: String,
    pub consumed: bool,
}

/// Manifest nested inside `BackgroundSubagentRunV2`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundSubagentManifestV2 {
    pub version: u8,
    pub execution: SubagentExecutionModeV2,
    pub context: SubagentContextModeV2,
    pub reusable_authority: bool,
    pub accepted_at: i64,
    pub task: String,
    pub authority: SubagentAuthorityV2,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_schema_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acceptance_policy_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_agent_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_agent_digest: Option<String>,
}

/// Private background subagent record (`BackgroundSubagentRunV2`).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundSubagentRunV2 {
    pub version: u8,
    pub manifest: BackgroundSubagentManifestV2,
    pub snapshot: SubagentRunSnapshotV2,
    pub events: Vec<BackgroundSubagentEventV2>,
    pub steering: Vec<BackgroundSubagentSteerV2>,
    pub wait_count: u32,
    pub waited_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal_report: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report_truncated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice_delivered: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resumed_from_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree_owner_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structured_output_status: Option<SubagentStructuredOutputStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acceptance_status: Option<SubagentAcceptanceStatus>,
}

/// Validates a `BackgroundSubagentRunV2` strictly (`parseBackgroundSubagentRunV2`).
pub fn validate_background_subagent_run_v2(run: &BackgroundSubagentRunV2) -> Option<()> {
    if run.version != SUBAGENT_RUN_STORE_V2_VERSION
        || run.manifest.version != SUBAGENT_RUN_STORE_V2_VERSION
        || run.manifest.execution != SubagentExecutionModeV2::Background
        || run.manifest.context != SubagentContextModeV2::Fresh
        || run.manifest.reusable_authority
        || run.manifest.accepted_at < 0
        || run.manifest.task.is_empty()
        || run.manifest.task.chars().count() > MAX_BACKGROUND_TASK_PREVIEW_CHARS_V2
        || run.manifest.task.contains('\0')
        || sanitize_subagent_text(&run.manifest.task) != run.manifest.task
        || run.events.is_empty()
        || run.events.len() > MAX_BACKGROUND_EVENTS_V2
        || run.steering.len() > MAX_BACKGROUND_STEERS_V2
        || run.wait_count as usize > MAX_BACKGROUND_WAITS_V2
        || run.waited_ms > (MAX_BACKGROUND_WAITS_V2 as u64) * MAX_BACKGROUND_WAIT_MS_V2
    {
        return None;
    }
    let auth = &run.manifest.authority;
    if auth.execution != SubagentExecutionModeV2::Background
        || auth.context != SubagentContextModeV2::Fresh
        || auth.depth != 1
        || auth.parent_run_id.is_some()
        || auth.tree_root_id != auth.run_id
        || auth.capabilities.delegation
    {
        return None;
    }
    validate_subagent_run_snapshot_v2(&run.snapshot)?;
    let snap = &run.snapshot;
    if snap.execution != SubagentExecutionModeV2::Background
        || snap.context != SubagentContextModeV2::Fresh
        || snap.run_id != auth.run_id
        || snap.generation_id != auth.generation_id
        || snap.chat_id != auth.chat_id
        || snap.workspace_id != auth.workspace_id
        || snap.authority_revision != auth.authority_revision
        || snap.task_preview != run.manifest.task
    {
        return None;
    }
    if let Some(ref d) = run.manifest.output_schema_digest
        && !is_sha256_hex(d)
    {
        return None;
    }
    if let Some(ref d) = run.manifest.acceptance_policy_digest
        && !is_sha256_hex(d)
    {
        return None;
    }
    if run.manifest.custom_agent_name.is_some() != run.manifest.custom_agent_digest.is_some() {
        return None;
    }
    if let Some(ref name) = run.manifest.custom_agent_name
        && !is_valid_custom_agent_slug(name)
    {
        return None;
    }
    if let Some(ref digest) = run.manifest.custom_agent_digest
        && !is_sha256_hex(digest)
    {
        return None;
    }
    let is_terminal = snap.state.is_terminal();
    if let Some(ref report) = run.terminal_report
        && (!is_terminal
            || report.is_empty()
            || report.chars().count() > MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2
            || report.contains('\0')
            || sanitize_subagent_text(report) != *report)
    {
        return None;
    }
    if run.report_truncated == Some(true) && (!is_terminal || run.terminal_report.is_none()) {
        return None;
    }
    if run.notice_delivered == Some(true) && !is_terminal {
        return None;
    }
    if let Some(ref gid) = run.group_id
        && !is_safe_subagent_identifier(gid)
    {
        return None;
    }
    if let Some(ref prev) = run.resumed_from_run_id
        && (!is_safe_subagent_identifier(prev) || prev == &snap.run_id)
    {
        return None;
    }
    if let Some(ref owner) = run.worktree_owner_run_id
        && (!is_safe_subagent_identifier(owner) || owner == &snap.run_id)
    {
        return None;
    }
    if run.structured_output_status.is_some()
        && (!is_terminal
            || (run.manifest.output_schema_digest.is_none() && run.manifest.acceptance_policy_digest.is_none()))
    {
        return None;
    }
    let mut prev_seq = 0u32;
    for (idx, ev) in run.events.iter().enumerate() {
        if ev.sequence < 1 || ev.at < 0 || (idx > 0 && ev.sequence != prev_seq + 1) {
            return None;
        }
        prev_seq = ev.sequence;
    }
    for (idx, steer) in run.steering.iter().enumerate() {
        if steer.sequence != (idx as u32) + 1
            || steer.at < 0
            || steer.instruction.is_empty()
            || steer.instruction.chars().count() > MAX_BACKGROUND_STEER_CHARS_V2
            || steer.instruction.contains('\0')
            || sanitize_subagent_text(&steer.instruction) != steer.instruction
        {
            return None;
        }
    }
    Some(())
}

/// Parses a `BackgroundSubagentRunV2` from JSON.
pub fn parse_background_subagent_run_v2(value: &serde_json::Value) -> Option<BackgroundSubagentRunV2> {
    let parsed: BackgroundSubagentRunV2 = serde_json::from_value(value.clone()).ok()?;
    validate_background_subagent_run_v2(&parsed)?;
    Some(parsed)
}

/// Digest-only V2 acceptance record (`SubagentAcceptanceRecordV2`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentAcceptanceRecordV2 {
    pub version: u8,
    pub run_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub mode: String,
    pub review_required: bool,
    pub status: SubagentAcceptanceStatus,
    pub policy_digest: String,
    pub updated_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verify_command_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verify_schema_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verify_effect_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verify_exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviewer_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviewer_verdict: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocker_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rejection_code: Option<String>,
}

pub fn validate_acceptance_record_v2(rec: &SubagentAcceptanceRecordV2) -> Option<()> {
    if rec.version != 1
        || !is_safe_subagent_identifier(&rec.run_id)
        || !is_safe_subagent_identifier(&rec.chat_id)
        || !is_safe_subagent_identifier(&rec.workspace_id)
        || !matches!(rec.mode.as_str(), "none" | "attested" | "checked" | "verified")
        || !is_sha256_hex(&rec.policy_digest)
        || rec.updated_at < 0
    {
        return None;
    }
    if let Some(ref d) = rec.verify_command_digest
        && !is_sha256_hex(d)
    {
        return None;
    }
    if let Some(ref d) = rec.verify_schema_digest
        && !is_sha256_hex(d)
    {
        return None;
    }
    if let Some(ref id) = rec.verify_effect_id
        && !is_safe_subagent_identifier(id)
    {
        return None;
    }
    if let Some(ref id) = rec.reviewer_run_id
        && !is_safe_subagent_identifier(id)
    {
        return None;
    }
    if let Some(ref v) = rec.reviewer_verdict
        && !matches!(v.as_str(), "approve" | "reject")
    {
        return None;
    }
    Some(())
}

pub fn acceptance_record_is_monotonic(current: &SubagentAcceptanceRecordV2, next: &SubagentAcceptanceRecordV2) -> bool {
    current.run_id == next.run_id
        && current.chat_id == next.chat_id
        && current.workspace_id == next.workspace_id
        && current.policy_digest == next.policy_digest
        && next.updated_at >= current.updated_at
        && subagent_acceptance_status_progresses(Some(current.status), Some(next.status))
}

/// Active resume claim on a durable workflow record.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowResumeClaimV2 {
    pub claim_id: String,
    pub owner_id: String,
    pub claimed_at: i64,
    pub expires_at: i64,
}

/// Durable workflow record stored in V2 database (`WorkflowRunRecordV2`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunRecordV2 {
    pub version: u8,
    pub workflow_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub state: String,
    pub updated_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_claim: Option<WorkflowResumeClaimV2>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

pub fn validate_workflow_run_record_v2(wf: &WorkflowRunRecordV2) -> Option<()> {
    if !is_safe_subagent_identifier(&wf.workflow_id)
        || !is_safe_subagent_identifier(&wf.chat_id)
        || !is_safe_subagent_identifier(&wf.workspace_id)
        || wf.updated_at < 0
    {
        return None;
    }
    if let Some(ref claim) = wf.active_claim
        && (!is_safe_subagent_identifier(&claim.claim_id)
            || !is_safe_subagent_identifier(&claim.owner_id)
            || claim.claimed_at < 0
            || claim.expires_at < claim.claimed_at)
    {
        return None;
    }
    Some(())
}

/// Canonical mutable V2 database (`MutableSubagentRunDatabaseV2`).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MutableSubagentRunDatabaseV2 {
    pub version: u8,
    pub store_revision: u64,
    pub migration: SubagentRunMigrationV2,
    pub snapshots: Vec<SubagentRunSnapshotV2>,
    pub manifests: Vec<SubagentPrivateRunManifestV2>,
    pub approvals: Vec<DurableSubagentApprovalV2>,
    pub effects: Vec<DurableSubagentEffectV2>,
    pub background_runs: Vec<BackgroundSubagentRunV2>,
    #[serde(default)]
    pub acceptance_records: Vec<SubagentAcceptanceRecordV2>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflows: Option<Vec<WorkflowRunRecordV2>>,
    pub pending_chat_deletions: Vec<String>,
    #[serde(default)]
    pub deletion_transactions: Vec<serde_json::Value>,
}

/// TS `parseMutableSubagentPrivateRunManifestV2`: exact keys, safe identifiers, a 1–240 char task,
/// digest formats, a structured-output status only beside a digest, paired custom-agent fields,
/// and (for `v2_native`) a valid authority.
pub fn parse_mutable_subagent_private_run_manifest_v2(
    value: &serde_json::Value,
) -> Option<SubagentPrivateRunManifestV2> {
    const V1_KEYS: &[&str] = &[
        "version",
        "provenance",
        "runId",
        "generationId",
        "childId",
        "chatId",
        "workspaceId",
        "task",
        "reusableAuthority",
    ];
    const V2_OPTIONAL: &[&str] = &[
        "outputSchemaDigest",
        "structuredOutputStatus",
        "acceptancePolicyDigest",
        "acceptanceStatus",
        "customAgentName",
        "customAgentDigest",
    ];
    let object = value.as_object()?;
    let native = match object.get("provenance")?.as_str()? {
        "v1_import" => false,
        "v2_native" => true,
        _ => return None,
    };
    let required_count = V1_KEYS.len() + usize::from(native);
    let present_required = V1_KEYS.iter().filter(|k| object.contains_key(**k)).count()
        + usize::from(native && object.contains_key("authority"));
    let allowed = |key: &str| V1_KEYS.contains(&key) || (native && (key == "authority" || V2_OPTIONAL.contains(&key)));
    if present_required != required_count || object.keys().any(|key| !allowed(key)) {
        return None;
    }
    let manifest: SubagentPrivateRunManifestV2 = serde_json::from_value(value.clone()).ok()?;
    let task_len = manifest.task.encode_utf16().count();
    if manifest.version != SUBAGENT_RUN_STORE_V2_VERSION
        || manifest.reusable_authority
        || ![&manifest.run_id, &manifest.generation_id, &manifest.child_id, &manifest.chat_id, &manifest.workspace_id]
            .iter()
            .all(|id| is_safe_subagent_identifier(id))
        || task_len == 0
        || task_len > 240
        || manifest.task.contains('\0')
        || manifest.output_schema_digest.as_deref().is_some_and(|d| !is_sha256_hex(d))
        || (manifest.structured_output_status.is_some()
            && manifest.output_schema_digest.is_none()
            && manifest.acceptance_policy_digest.is_none())
        || manifest.acceptance_policy_digest.as_deref().is_some_and(|d| !is_sha256_hex(d))
        || manifest.custom_agent_name.as_deref().is_some_and(|n| !is_valid_custom_agent_slug(n))
        || manifest.custom_agent_digest.as_deref().is_some_and(|d| !is_sha256_hex(d))
        || manifest.custom_agent_name.is_some() != manifest.custom_agent_digest.is_some()
        || native != manifest.authority.is_some()
    {
        return None;
    }
    Some(manifest)
}

fn manifest_matches_snapshot(manifest: &SubagentPrivateRunManifestV2, snapshot: &SubagentRunSnapshotV2) -> bool {
    if manifest.version != SUBAGENT_RUN_STORE_V2_VERSION
        || manifest.reusable_authority
        || manifest.run_id != snapshot.run_id
        || manifest.generation_id != snapshot.generation_id
        || manifest.child_id != snapshot.child_id
        || manifest.chat_id != snapshot.chat_id
        || manifest.workspace_id != snapshot.workspace_id
        || manifest.task != snapshot.task_preview
    {
        return false;
    }
    if manifest.custom_agent_name.is_some() != manifest.custom_agent_digest.is_some() {
        return false;
    }
    // TS `parseNativeManifest`: digests are sha256 hex, and a structured-output status without an
    // output-schema or acceptance digest fails closed.
    if manifest.output_schema_digest.as_deref().is_some_and(|d| !is_sha256_hex(d))
        || manifest.acceptance_policy_digest.as_deref().is_some_and(|d| !is_sha256_hex(d))
        || (manifest.structured_output_status.is_some()
            && manifest.output_schema_digest.is_none()
            && manifest.acceptance_policy_digest.is_none())
    {
        return false;
    }
    if let Some(ref name) = manifest.custom_agent_name
        && (!is_valid_custom_agent_slug(name) || snapshot.agent_name.as_deref() != Some(name.as_str()))
    {
        return false;
    }
    if let Some(ref digest) = manifest.custom_agent_digest
        && !is_sha256_hex(digest)
    {
        return false;
    }
    match manifest.provenance {
        SubagentManifestProvenanceV2::V1Import => {
            manifest.authority.is_none()
                && snapshot.authority_revision == 0
                && manifest.output_schema_digest.is_none()
                && manifest.structured_output_status.is_none()
                && manifest.acceptance_policy_digest.is_none()
                && manifest.acceptance_status.is_none()
        }
        SubagentManifestProvenanceV2::V2Native => {
            let Some(ref auth) = manifest.authority else {
                return false;
            };
            auth.run_id == snapshot.run_id
                && auth.generation_id == snapshot.generation_id
                && auth.chat_id == snapshot.chat_id
                && auth.workspace_id == snapshot.workspace_id
                && auth.depth == snapshot.depth
                && auth.parent_run_id == snapshot.parent_run_id
                && auth.execution == snapshot.execution
                && auth.context == snapshot.context
                && auth.authority_revision == snapshot.authority_revision
                && snapshot.authority_revision >= 1
        }
    }
}

fn manifest_progresses_validly(
    current: &SubagentPrivateRunManifestV2,
    next: &SubagentPrivateRunManifestV2,
    is_terminal: bool,
) -> bool {
    if current.provenance != next.provenance
        || current.run_id != next.run_id
        || current.generation_id != next.generation_id
        || current.child_id != next.child_id
        || current.chat_id != next.chat_id
        || current.workspace_id != next.workspace_id
        || current.task != next.task
        || current.authority != next.authority
        || current.output_schema_digest != next.output_schema_digest
        || current.acceptance_policy_digest != next.acceptance_policy_digest
        || current.custom_agent_name != next.custom_agent_name
        || current.custom_agent_digest != next.custom_agent_digest
    {
        return false;
    }
    if !subagent_acceptance_status_progresses(current.acceptance_status, next.acceptance_status) {
        return false;
    }
    match (current.structured_output_status, next.structured_output_status) {
        (None, None) => true,
        (None, Some(_)) => is_terminal,
        (Some(a), Some(b)) => a == b,
        (Some(_), None) => false,
    }
}

fn validate_migration(m: &SubagentRunMigrationV2) -> Option<()> {
    if m.adapter_version != 1
        || m.migrated_at < 0
        || !is_subagent_run_store_generation(&m.source_generation)
        || !is_sha256_hex(&m.source_sha256)
    {
        return None;
    }
    match m.source {
        MigrationSourceV2::Missing => {
            if m.source_generation != "missing" {
                return None;
            }
        }
        MigrationSourceV2::V1 => {
            if m.source_generation == "missing" {
                return None;
            }
        }
    }
    Some(())
}

/// Strict validator for a complete V2 database (`parseSubagentRunDatabaseV2` / `parseMutableSubagentRunDatabaseV2`).
pub fn validate_mutable_subagent_run_database_v2(db: &MutableSubagentRunDatabaseV2) -> Option<()> {
    if db.version != SUBAGENT_RUN_STORE_V2_VERSION
        || db.store_revision == 0
        || db.snapshots.len() > MAX_STORED_SUBAGENT_RUNS
        || db.manifests.len() != db.snapshots.len()
        || db.approvals.len() != db.effects.len()
        || db.effects.len() > MAX_DURABLE_SUBAGENT_EFFECTS
        || db.pending_chat_deletions.len() > MAX_SUBAGENT_CHAT_TOMBSTONES
        || db.acceptance_records.len() > MAX_SUBAGENT_ACCEPTANCE_RECORDS
    {
        return None;
    }
    validate_migration(&db.migration)?;
    let mut pending_set = HashSet::new();
    for chat_id in &db.pending_chat_deletions {
        if !is_safe_subagent_identifier(chat_id) || !pending_set.insert(chat_id.as_str()) {
            return None;
        }
    }
    let mut snapshots_by_id: HashMap<&str, &SubagentRunSnapshotV2> = HashMap::new();
    for snap in &db.snapshots {
        validate_subagent_run_snapshot_v2(snap)?;
        if pending_set.contains(snap.chat_id.as_str()) {
            return None;
        }
        if snapshots_by_id.insert(snap.run_id.as_str(), snap).is_some() {
            return None;
        }
    }
    let mut manifests_by_id: HashMap<&str, &SubagentPrivateRunManifestV2> = HashMap::new();
    for manifest in &db.manifests {
        let snap = snapshots_by_id.get(manifest.run_id.as_str())?;
        if !manifest_matches_snapshot(manifest, snap) {
            return None;
        }
        if manifests_by_id.insert(manifest.run_id.as_str(), manifest).is_some() {
            return None;
        }
    }
    let mut bg_ids = HashSet::new();
    for bg in &db.background_runs {
        validate_background_subagent_run_v2(bg)?;
        if !bg_ids.insert(bg.snapshot.run_id.as_str()) {
            return None;
        }
        let snap = snapshots_by_id.get(bg.snapshot.run_id.as_str())?;
        if *snap != &bg.snapshot {
            return None;
        }
    }
    let mut approvals_by_id = HashMap::new();
    for a in &db.approvals {
        if pending_set.contains(a.chat_id.as_str()) {
            return None;
        }
        if approvals_by_id.insert(a.approval_id.as_str(), a).is_some() {
            return None;
        }
    }
    let mut effect_ids = HashSet::new();
    let mut run_tool_keys = HashSet::new();
    for eff in &db.effects {
        if pending_set.contains(eff.chat_id.as_str()) {
            return None;
        }
        if !effect_ids.insert(eff.effect_id.as_str()) {
            return None;
        }
        if !run_tool_keys.insert((eff.run_id.as_str(), eff.tool_call_id.as_str())) {
            return None;
        }
        let approval = approvals_by_id.get(eff.approval_id.as_str())?;
        if !durable_subagent_effect_records_match_v2(approval, eff) {
            return None;
        }
    }
    let mut acc_ids = HashSet::new();
    for acc in &db.acceptance_records {
        validate_acceptance_record_v2(acc)?;
        if pending_set.contains(acc.chat_id.as_str()) || !acc_ids.insert(acc.run_id.as_str()) {
            return None;
        }
    }
    if let Some(ref wfs) = db.workflows {
        // Earlier Rust builds kept twice as many; the next save cuts the list.
        if wfs.len() > 2 * MAX_STORED_WORKFLOW_RUNS_V2 {
            return None;
        }
        let mut wf_ids = HashSet::new();
        for wf in wfs {
            validate_workflow_run_record_v2(wf)?;
            if pending_set.contains(wf.chat_id.as_str()) || !wf_ids.insert(wf.workflow_id.as_str()) {
                return None;
            }
        }
    }
    Some(())
}

/// Parses and validates a V2 database from a `serde_json::Value`.
pub fn parse_mutable_subagent_run_database_v2(value: &serde_json::Value) -> Option<MutableSubagentRunDatabaseV2> {
    let parsed = parse_v2_records(value)?;
    validate_mutable_subagent_run_database_v2(&parsed)?;
    Some(parsed)
}

fn parse_v2_records(value: &serde_json::Value) -> Option<MutableSubagentRunDatabaseV2> {
    // TS `value.approvals.map(parseDurableSubagentApprovalV2)` / `value.effects.map(parseDurableSubagentEffectV2)`:
    // every persisted record must pass the strict record parser (exact keys, safe ids, digests).
    let records_parse = |key: &str, parse: fn(&serde_json::Value) -> bool| {
        value.get(key).and_then(serde_json::Value::as_array).is_none_or(|items| items.iter().all(parse))
    };
    if !records_parse("approvals", |v| crate::effect_v2::parse_durable_subagent_approval_v2(v).is_some())
        || !records_parse("effects", |v| crate::effect_v2::parse_durable_subagent_effect_v2(v).is_some())
    {
        return None;
    }
    serde_json::from_value(value.clone()).ok()
}

/// Alias matching `parseSubagentRunDatabaseV2`.
pub fn parse_subagent_run_database_v2(value: &serde_json::Value) -> Option<MutableSubagentRunDatabaseV2> {
    parse_mutable_subagent_run_database_v2(value)
}

fn parse_durable_v2_bytes(bytes: &[u8]) -> Result<MutableSubagentRunDatabaseV2, SubagentRunStoreError> {
    let parse = || {
        let raw = std::str::from_utf8(bytes).ok().filter(|raw| raw.len() <= MAX_SUBAGENT_RUN_STORE_BYTES)?;
        assert_unique_json_object_keys(raw).ok()?;
        let mut saved = serde_json::from_str(raw).ok()?;
        filter_saved_database(&mut saved);
        parse_mutable_subagent_run_database_v2(&saved)
    };
    parse().ok_or_else(|| {
        SubagentRunStoreError("Subagent V2 storage contains unreadable evidence and was preserved.".to_owned())
    })
}

/// A run and its manifest with the texts that Electron accepts in the shared file.
fn saved_run_and_manifest(
    snapshot: &SubagentRunSnapshotV2,
    manifest: &SubagentPrivateRunManifestV2,
) -> Result<(SubagentRunSnapshotV2, SubagentPrivateRunManifestV2), SubagentRunStoreError> {
    let filter_run = |run: &mut serde_json::Value| {
        filter_saved_run(run);
    };
    saved_as_main_reads_it(snapshot, filter_run, parse_subagent_run_snapshot_v2)
        .zip(saved_as_main_reads_it(manifest, filter_saved_manifest, parse_mutable_subagent_private_run_manifest_v2))
        .ok_or_else(|| SubagentRunStoreError("Invalid subagent V2 run and manifest.".to_owned()))
}

fn sort_v2_snapshots_newest_first(snapshots: &mut [SubagentRunSnapshotV2]) {
    snapshots.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| b.started_at.cmp(&a.started_at))
            .then_with(|| a.run_id.cmp(&b.run_id))
    });
}

fn v1_to_v2_snapshot(v1: &SubagentRunSnapshotV1, migrate_time: i64) -> SubagentRunSnapshotV2 {
    let (state, revision, updated_at, finished_at, activity) = if v1.state.is_terminal() {
        let s = match v1.state {
            SubagentRunState::Completed => SubagentRunStateV2::Completed,
            SubagentRunState::Failed => SubagentRunStateV2::Failed,
            SubagentRunState::TimedOut => SubagentRunStateV2::TimedOut,
            SubagentRunState::Interrupted => SubagentRunStateV2::Interrupted,
            _ => SubagentRunStateV2::Interrupted,
        };
        (s, v1.revision, v1.updated_at, v1.finished_at, v1.activity.clone())
    } else {
        let t = v1.updated_at.max(migrate_time);
        (
            SubagentRunStateV2::Interrupted,
            v1.revision + 1,
            t,
            Some(t),
            Some("Interrupted before completion.".to_owned()),
        )
    };
    SubagentRunSnapshotV2 {
        version: SUBAGENT_RUN_STORE_V2_VERSION,
        run_id: v1.run_id.clone(),
        group_id: v1.group_id.clone(),
        generation_id: v1.generation_id.clone(),
        child_id: v1.child_id.clone(),
        chat_id: v1.chat_id.clone(),
        workspace_id: v1.workspace_id.clone(),
        revision,
        role: v1.role,
        label: v1.label.clone(),
        task_preview: v1.task_preview.clone(),
        state,
        started_at: v1.started_at,
        updated_at,
        finished_at,
        model_id: v1.model_id.clone(),
        provider_id: v1.provider_id.clone(),
        thinking_level: v1.thinking_level.clone(),
        model_selection: v1.model_selection,
        turns: v1.turns,
        tools: v1.tools,
        tokens: v1.tokens,
        activity,
        latest_text: v1.latest_text.clone(),
        milestones: v1.milestones.clone(),
        terminal_markdown: v1.terminal_markdown.clone(),
        error: v1.error.clone(),
        warnings: v1.warnings.clone(),
        projection_notices: v1.projection_notices.clone(),
        depth: 1,
        parent_run_id: None,
        retry_of_run_id: None,
        execution: SubagentExecutionModeV2::Foreground,
        context: SubagentContextModeV2::Fresh,
        authority_revision: 0,
        worktree_summary: None,
        usage: None,
        acceptance_status: None,
        watchdog_status: None,
        agent_name: None,
        workflow: None,
        can_resume_workflow: None,
    }
}

/// Reads the raw V1 checkpoint for coordinating V1 rollback-journal updates (`readSubagentRunStoreV1CheckpointV2`).
pub async fn read_subagent_run_store_v1_checkpoint_v2(
    v1_storage: &dyn SubagentRunStoreStorage,
) -> Result<SubagentRunStoreV1CheckpointV2, SubagentRunStoreError> {
    match v1_storage.read().await? {
        SubagentRunStoreReadResult::Missing => Ok(SubagentRunStoreV1CheckpointV2 {
            source: MigrationSourceV2::Missing,
            source_generation: "missing".to_owned(),
            source_sha256: EMPTY_SHA256.to_owned(),
        }),
        SubagentRunStoreReadResult::Oversized { .. } => {
            Err(SubagentRunStoreError("V1 store contains oversized evidence and cannot be checkpointed.".to_owned()))
        }
        SubagentRunStoreReadResult::Data { contents, generation } => {
            if !is_subagent_run_store_generation(&generation) {
                return Err(SubagentRunStoreError("V1 store returned an invalid generation token.".to_owned()));
            }
            Ok(SubagentRunStoreV1CheckpointV2 {
                source: MigrationSourceV2::V1,
                source_generation: generation,
                source_sha256: sha256_hex_bytes(&contents),
            })
        }
    }
}

/// Two-phase lossless V1 -> V2 migration (`migrateSubagentRunStoreV2`).
/// Never mutates V1 bytes; fails closed on invalid V1, corrupt V2, or V1 drift between prepare
/// and commit; idempotent once committed even if V1's filesystem generation changes with identical bytes.
pub async fn migrate_subagent_run_store_v2(
    v1_storage: &dyn SubagentRunStoreStorage,
    v2_storage: &dyn SubagentRunStoreStorage,
    now: impl Fn() -> i64,
) -> Result<MutableSubagentRunDatabaseV2, SubagentRunStoreError> {
    // 1. Read V1 source without mutating it.
    let (v1_source, v1_gen, v1_sha, v1_db) = match v1_storage.read().await? {
        SubagentRunStoreReadResult::Missing => {
            (MigrationSourceV2::Missing, "missing".to_owned(), EMPTY_SHA256.to_owned(), None)
        }
        SubagentRunStoreReadResult::Oversized { .. } => {
            return Err(SubagentRunStoreError(
                "V1 store contains oversized evidence and cannot be migrated.".to_owned(),
            ));
        }
        SubagentRunStoreReadResult::Data { contents, generation } => {
            if contents.is_empty() {
                return Err(SubagentRunStoreError("V1 store is empty and cannot be migrated.".to_owned()));
            }
            let raw = std::str::from_utf8(&contents)
                .map_err(|_| SubagentRunStoreError("V1 store contains non-UTF-8 bytes.".to_owned()))?;
            let parsed = parse_subagent_run_database_v1_for_migration(raw)?;
            (MigrationSourceV2::V1, generation, sha256_hex_bytes(&contents), Some(parsed))
        }
    };

    // 2. Read current V2 state.
    let (existing_v2, v2_gen) = match v2_storage.read().await? {
        SubagentRunStoreReadResult::Missing => (None, "missing".to_owned()),
        SubagentRunStoreReadResult::Oversized { .. } => {
            return Err(SubagentRunStoreError("Corrupt V2 migration evidence (oversized) was preserved.".to_owned()));
        }
        SubagentRunStoreReadResult::Data { contents, generation } => {
            let parsed = parse_durable_v2_bytes(&contents).map_err(|_| {
                SubagentRunStoreError("Corrupt V2 migration evidence was preserved without fallback.".to_owned())
            })?;
            (Some(parsed), generation)
        }
    };

    if let Some(existing) = existing_v2 {
        if existing.migration.status == MigrationStatusV2::Committed {
            if existing.migration.source != v1_source || existing.migration.source_sha256 != v1_sha {
                return Err(SubagentRunStoreError("V1 source changed after V2 migration committed.".to_owned()));
            }
            return Ok(existing);
        }
        // Resume from `prepared`.
        if existing.migration.source != v1_source || existing.migration.source_sha256 != v1_sha {
            return Err(SubagentRunStoreError(
                "V1 source changed before prepared V2 migration could commit.".to_owned(),
            ));
        }
        let mut committed = existing;
        committed.store_revision += 1;
        committed.migration.status = MigrationStatusV2::Committed;
        let mut serialized = serde_json::to_string_pretty(&committed)
            .map_err(|e| SubagentRunStoreError(format!("Failed to serialize V2 commit: {e}")))?;
        serialized.push('\n');
        v2_storage.write(&v2_gen, &serialized).await?;
        return Ok(committed);
    }

    // 3. Build prepared V2 database.
    let migrated_at = now().max(0);
    let mut snapshots = Vec::new();
    let mut manifests = Vec::new();
    let mut pending_chat_deletions = Vec::new();
    if let Some(v1) = v1_db {
        pending_chat_deletions = v1.pending_chat_deletions;
        for run in &v1.runs {
            let snap = v1_to_v2_snapshot(run, migrated_at);
            manifests.push(SubagentPrivateRunManifestV2::v1_import_for(&snap));
            snapshots.push(snap);
        }
        sort_v2_snapshots_newest_first(&mut snapshots);
    }
    let prepared = MutableSubagentRunDatabaseV2 {
        version: SUBAGENT_RUN_STORE_V2_VERSION,
        store_revision: 1,
        migration: SubagentRunMigrationV2 {
            status: MigrationStatusV2::Prepared,
            adapter_version: 1,
            source: v1_source,
            source_generation: v1_gen,
            source_sha256: v1_sha.clone(),
            migrated_at,
        },
        snapshots,
        manifests,
        approvals: Vec::new(),
        effects: Vec::new(),
        background_runs: Vec::new(),
        acceptance_records: Vec::new(),
        workflows: None,
        pending_chat_deletions,
        deletion_transactions: Vec::new(),
    };
    let mut prep_json = serde_json::to_string_pretty(&prepared)
        .map_err(|e| SubagentRunStoreError(format!("Failed to serialize V2 prepare: {e}")))?;
    prep_json.push('\n');
    let prepared_gen = v2_storage.write(&v2_gen, &prep_json).await?;

    // 4. Re-verify V1 bytes before committing (survives filesystem generation change when bytes match).
    let recheck = read_subagent_run_store_v1_checkpoint_v2(v1_storage).await?;
    if recheck.source != v1_source || recheck.source_sha256 != v1_sha {
        return Err(SubagentRunStoreError("V1 source changed before V2 migration commit.".to_owned()));
    }

    let mut committed = prepared;
    committed.store_revision = 2;
    committed.migration.status = MigrationStatusV2::Committed;
    let mut commit_json = serde_json::to_string_pretty(&committed)
        .map_err(|e| SubagentRunStoreError(format!("Failed to serialize V2 commit: {e}")))?;
    commit_json.push('\n');
    v2_storage.write(&prepared_gen, &commit_json).await?;
    Ok(committed)
}

/// Input for `SubagentRunStoreV2::prepare_effect`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareDurableSubagentEffectV2Input {
    pub approval_id: String,
    pub effect_id: String,
    pub run_id: String,
    pub chat_id: String,
    pub child_id: String,
    pub tool_call_id: String,
    pub tool_name: String,
    pub effect_kind: DurableSubagentEffectKindV2,
    pub argument_digest: String,
    pub effect_digest: String,
    pub authority_digest: String,
    pub expires_at: i64,
}

/// Input for `SubagentRunStoreV2::finish_effect`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FinishDurableSubagentEffectV2Input {
    pub approval_id: String,
    pub effect_id: String,
    pub run_id: String,
    pub chat_id: String,
    pub state: DurableSubagentEffectStateV2,
    pub terminal_digest: String,
}

/// Input for `SubagentRunStoreV2::claim_workflow_resume`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimWorkflowResumeInput {
    pub workflow_id: String,
    pub chat_id: String,
    pub claim_id: String,
    pub owner_id: String,
    pub ttl_ms: Option<i64>,
}

/// Outcome of `SubagentRunStoreV2::claim_workflow_resume`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum ClaimWorkflowResumeOutcome {
    Claimed(WorkflowRunRecordV2),
    NotFound,
    Busy,
    Deleted,
}

/// Options for `SubagentRunStoreV2`.
pub struct SubagentRunStoreV2Options {
    pub storage_factory: Option<StorageFactory>,
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    pub max_runs: usize,
    /// TS `subagentWorkflowResumeEnabled()` for `projectWorkflowResumability`; `None` reads the
    /// process environment, as TS does.
    pub workflow_resume_enabled: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

impl Default for SubagentRunStoreV2Options {
    fn default() -> Self {
        Self { storage_factory: None, now: None, max_runs: MAX_STORED_SUBAGENT_RUNS, workflow_resume_enabled: None }
    }
}

/// TS `isWorkflowExplicitlyResumable` over the stored record (`resumeChainDepth` rides in `extra`).
fn stored_workflow_explicitly_resumable(record: &WorkflowRunRecordV2) -> bool {
    const MAX_WORKFLOW_RESUME_CHAIN_DEPTH: u64 = 16;
    let depth = record.extra.get("resumeChainDepth").and_then(serde_json::Value::as_u64).unwrap_or(0);
    depth < MAX_WORKFLOW_RESUME_CHAIN_DEPTH
        && matches!(record.state.as_str(), "interrupted" | "failed" | "partial" | "stopped")
}

/// TS `projectWorkflowResumability`: a stage snapshot reads `canResumeWorkflow` from its
/// workflow's stored record in the same chat.
fn project_workflow_resumability(
    snapshot: &SubagentRunSnapshotV2,
    cached: &CachedV2,
    enabled: bool,
) -> SubagentRunSnapshotV2 {
    let mut cloned = snapshot.clone();
    if !enabled {
        cloned.can_resume_workflow = None;
        return cloned;
    }
    let Some(workflow_id) = cloned.workflow.as_ref().map(|w| w.workflow_id.clone()) else { return cloned };
    let Some(&idx) = cached.indexes.workflows_by_id.get(&workflow_id) else { return cloned };
    let Some(record) = cached.database.workflows.as_deref().and_then(|w| w.get(idx)) else { return cloned };
    if record.chat_id != cloned.chat_id {
        return cloned;
    }
    cloned.can_resume_workflow = stored_workflow_explicitly_resumable(record).then_some(true);
    cloned
}

struct V2Indexes {
    snapshots_by_run_id: HashMap<String, usize>,
    snapshots_by_chat_id: HashMap<String, Vec<usize>>,
    manifests_by_run_id: HashMap<String, usize>,
    approvals_by_id: HashMap<String, usize>,
    effects_by_id: HashMap<String, usize>,
    effects_by_approval_id: HashMap<String, usize>,
    effects_by_chat_id: HashMap<String, Vec<usize>>,
    effects_by_run_id: HashMap<String, Vec<usize>>,
    effects_by_run_and_tool: HashSet<(String, String)>,
    background_by_run_id: HashMap<String, usize>,
    acceptance_by_run_id: HashMap<String, usize>,
    workflows_by_id: HashMap<String, usize>,
    pending_deletion_set: HashSet<String>,
}

impl V2Indexes {
    fn build(db: &MutableSubagentRunDatabaseV2) -> Self {
        let mut snapshots_by_run_id = HashMap::with_capacity(db.snapshots.len());
        let mut snapshots_by_chat_id: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, s) in db.snapshots.iter().enumerate() {
            snapshots_by_run_id.insert(s.run_id.clone(), i);
            snapshots_by_chat_id.entry(s.chat_id.clone()).or_default().push(i);
        }
        let manifests_by_run_id = db.manifests.iter().enumerate().map(|(i, m)| (m.run_id.clone(), i)).collect();
        let approvals_by_id = db.approvals.iter().enumerate().map(|(i, a)| (a.approval_id.clone(), i)).collect();
        let mut effects_by_id = HashMap::with_capacity(db.effects.len());
        let mut effects_by_approval_id = HashMap::with_capacity(db.effects.len());
        let mut effects_by_chat_id: HashMap<String, Vec<usize>> = HashMap::new();
        let mut effects_by_run_id: HashMap<String, Vec<usize>> = HashMap::new();
        let mut effects_by_run_and_tool = HashSet::with_capacity(db.effects.len());
        for (i, e) in db.effects.iter().enumerate() {
            effects_by_id.insert(e.effect_id.clone(), i);
            effects_by_approval_id.insert(e.approval_id.clone(), i);
            effects_by_chat_id.entry(e.chat_id.clone()).or_default().push(i);
            effects_by_run_id.entry(e.run_id.clone()).or_default().push(i);
            effects_by_run_and_tool.insert((e.run_id.clone(), e.tool_call_id.clone()));
        }
        let background_by_run_id =
            db.background_runs.iter().enumerate().map(|(i, b)| (b.snapshot.run_id.clone(), i)).collect();
        let acceptance_by_run_id =
            db.acceptance_records.iter().enumerate().map(|(i, a)| (a.run_id.clone(), i)).collect();
        let workflows_by_id = db
            .workflows
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .enumerate()
            .map(|(i, w)| (w.workflow_id.clone(), i))
            .collect();
        let pending_deletion_set = db.pending_chat_deletions.iter().cloned().collect();
        Self {
            snapshots_by_run_id,
            snapshots_by_chat_id,
            manifests_by_run_id,
            approvals_by_id,
            effects_by_id,
            effects_by_approval_id,
            effects_by_chat_id,
            effects_by_run_id,
            effects_by_run_and_tool,
            background_by_run_id,
            acceptance_by_run_id,
            workflows_by_id,
            pending_deletion_set,
        }
    }
}

struct CachedV2 {
    database: MutableSubagentRunDatabaseV2,
    generation: String,
    raw_bytes: Vec<u8>,
    indexes: V2Indexes,
}

struct V2Inner {
    directory: PathBuf,
    storage_factory: StorageFactory,
    storage: Option<Arc<dyn SubagentRunStoreStorage>>,
    initialized: bool,
    cache: Option<CachedV2>,
    deleted_chats: HashSet<String>,
    local_deletion_attempts: HashSet<String>,
    run_reservations: HashSet<String>,
    local_unknown_effects: HashMap<String, DurableSubagentEffectV2>,
}

impl V2Inner {
    fn storage(&mut self) -> Arc<dyn SubagentRunStoreStorage> {
        if let Some(ref s) = self.storage {
            return Arc::clone(s);
        }
        let created = (self.storage_factory)(self.directory.clone());
        self.storage = Some(Arc::clone(&created));
        created
    }
}

fn effect_owner_matches(eff: &DurableSubagentEffectV2, owner: &DurableSubagentEffectOwnerV2) -> bool {
    eff.approval_id == owner.approval_id
        && eff.effect_id == owner.effect_id
        && eff.run_id == owner.run_id
        && eff.chat_id == owner.chat_id
}

fn interrupt_v2(snapshot: &SubagentRunSnapshotV2, restart_time: i64) -> Option<SubagentRunSnapshotV2> {
    if snapshot.state.is_terminal() {
        return None;
    }
    let updated_at = snapshot.updated_at.max(restart_time);
    let mut next = snapshot.clone();
    next.revision += 1;
    next.state = SubagentRunStateV2::Interrupted;
    next.updated_at = updated_at;
    next.finished_at = Some(updated_at);
    next.activity = Some("Interrupted before completion.".to_owned());
    Some(next)
}

/// The V2-native private manifest the store derives for a background lifecycle record (what
/// `background_put` writes beside the snapshot); hosts register it so their snapshot
/// publications match the stored manifest.
pub fn background_run_native_manifest_v2(run: &BackgroundSubagentRunV2) -> SubagentPrivateRunManifestV2 {
    native_manifest_for_background(run)
}

fn native_manifest_for_background(run: &BackgroundSubagentRunV2) -> SubagentPrivateRunManifestV2 {
    SubagentPrivateRunManifestV2 {
        version: SUBAGENT_RUN_STORE_V2_VERSION,
        provenance: SubagentManifestProvenanceV2::V2Native,
        run_id: run.snapshot.run_id.clone(),
        generation_id: run.snapshot.generation_id.clone(),
        child_id: run.snapshot.child_id.clone(),
        chat_id: run.snapshot.chat_id.clone(),
        workspace_id: run.snapshot.workspace_id.clone(),
        task: run.manifest.task.clone(),
        reusable_authority: false,
        authority: Some(run.manifest.authority.clone()),
        output_schema_digest: run.manifest.output_schema_digest.clone(),
        structured_output_status: run.structured_output_status,
        acceptance_policy_digest: run.manifest.acceptance_policy_digest.clone(),
        acceptance_status: run.acceptance_status,
        custom_agent_name: run.manifest.custom_agent_name.clone(),
        custom_agent_digest: run.manifest.custom_agent_digest.clone(),
    }
}

fn is_valid_background_terminal_notice_delivery(
    current: &BackgroundSubagentRunV2,
    next: &BackgroundSubagentRunV2,
) -> bool {
    if !current.snapshot.state.is_terminal() {
        return false;
    }
    if current.notice_delivered == Some(true) || next.notice_delivered != Some(true) {
        return false;
    }
    if next.snapshot.revision != current.snapshot.revision + 1 {
        return false;
    }
    let mut expected_snap = current.snapshot.clone();
    expected_snap.revision = next.snapshot.revision;
    if expected_snap != next.snapshot {
        return false;
    }
    let mut expected = current.clone();
    expected.snapshot = expected_snap;
    expected.notice_delivered = Some(true);
    &expected == next
}

/// Canonical strict V2 run store (`createSubagentRunStoreV2`).
pub struct SubagentRunStoreV2 {
    inner: Mutex<V2Inner>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    max_runs: usize,
    workflow_resume_enabled: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl SubagentRunStoreV2 {
    pub fn new(directory: impl Into<PathBuf>, options: SubagentRunStoreV2Options) -> Self {
        let dir = directory.into();
        let storage_factory: StorageFactory =
            options.storage_factory.unwrap_or_else(|| Arc::new(|d| Arc::new(NativeSubagentRunStoreStorage::new(d))));
        let now =
            options.now.unwrap_or_else(|| Arc::new(|| aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())));
        Self {
            inner: Mutex::new(V2Inner {
                directory: dir,
                storage_factory,
                storage: None,
                initialized: false,
                cache: None,
                deleted_chats: HashSet::new(),
                local_deletion_attempts: HashSet::new(),
                run_reservations: HashSet::new(),
                local_unknown_effects: HashMap::new(),
            }),
            now,
            max_runs: options.max_runs.clamp(1, MAX_STORED_SUBAGENT_RUNS),
            // Without a host flag the store uses the flag's default (no environment overrides);
            // production passes the app's environment snapshot.
            workflow_resume_enabled: options
                .workflow_resume_enabled
                .unwrap_or_else(|| Arc::new(|| crate::feature_flag::subagent_workflow_resume_enabled(&HashMap::new()))),
        }
    }

    fn current_time(&self) -> i64 {
        (self.now)().max(0)
    }

    fn reconcile_local_state(guard: &mut V2Inner) {
        let Some(ref cached) = guard.cache else {
            return;
        };
        guard.local_unknown_effects.retain(|effect_id, local| {
            let Some(&idx) = cached.indexes.effects_by_id.get(effect_id) else {
                return false;
            };
            let persisted = &cached.database.effects[idx];
            if is_durable_subagent_effect_terminal_v2(persisted.state) {
                return false;
            }
            persisted.approval_id == local.approval_id
                && persisted.run_id == local.run_id
                && persisted.chat_id == local.chat_id
        });
        for chat_id in &cached.indexes.pending_deletion_set {
            guard.deleted_chats.insert(chat_id.clone());
        }
        let pending = &cached.indexes.pending_deletion_set;
        let attempts = &guard.local_deletion_attempts;
        guard.deleted_chats.retain(|c| pending.contains(c) || attempts.contains(c));
    }

    async fn read_inner(&self, guard: &mut V2Inner, force_reload: bool) -> Result<(), SubagentRunStoreError> {
        let store_storage = guard.storage();
        let has_stat = store_storage.stat().is_some();
        if !force_reload && guard.cache.is_some() && has_stat {
            let stat_res = match store_storage.stat() {
                Some(fut) => match fut.await {
                    Ok(res) => Some(res),
                    Err(err) if err.failure == SubagentRunStoreFailure::InvalidMode => {
                        guard.cache = None;
                        None
                    }
                    Err(err) => {
                        guard.cache = None;
                        return Err(err.into());
                    }
                },
                None => None,
            };
            if let Some(res) = stat_res {
                match res {
                    SubagentRunStoreStatResult::Missing => {
                        guard.cache = None;
                        return Err(SubagentRunStoreError("Committed subagent V2 storage is missing.".to_owned()));
                    }
                    SubagentRunStoreStatResult::Oversized { .. } => {
                        guard.cache = None;
                        return Err(SubagentRunStoreError(
                            "Subagent V2 storage contains oversized evidence and was preserved.".to_owned(),
                        ));
                    }
                    SubagentRunStoreStatResult::Data { generation } => {
                        if guard.cache.as_ref().is_some_and(|c| c.generation == generation) {
                            Self::reconcile_local_state(guard);
                            return Ok(());
                        }
                        guard.cache = None;
                    }
                }
            }
        }
        let previous = if force_reload { None } else { guard.cache.take() };
        guard.cache = None;
        let durable = store_storage.read().await?;
        let (contents, generation) = match durable {
            SubagentRunStoreReadResult::Missing => {
                return Err(SubagentRunStoreError("Committed subagent V2 storage is missing.".to_owned()));
            }
            SubagentRunStoreReadResult::Oversized { .. } => {
                return Err(SubagentRunStoreError(
                    "Subagent V2 storage contains oversized evidence and was preserved.".to_owned(),
                ));
            }
            SubagentRunStoreReadResult::Data { contents, generation } => (contents, generation),
        };
        if !has_stat
            && let Some(prev) = previous
            && prev.generation == generation
            && prev.raw_bytes == contents
        {
            guard.cache = Some(prev);
            Self::reconcile_local_state(guard);
            return Ok(());
        }
        let database = parse_durable_v2_bytes(&contents)?;
        if database.migration.status != MigrationStatusV2::Committed {
            return Err(SubagentRunStoreError("Subagent V2 storage is not committed.".to_owned()));
        }
        let indexes = V2Indexes::build(&database);
        guard.cache = Some(CachedV2 { database, generation, raw_bytes: contents, indexes });
        Self::reconcile_local_state(guard);
        Ok(())
    }

    async fn write_inner(
        &self,
        guard: &mut V2Inner,
        expected: &str,
        database: MutableSubagentRunDatabaseV2,
    ) -> Result<(), SubagentRunStoreError> {
        if validate_mutable_subagent_run_database_v2(&database).is_none() {
            return Err(SubagentRunStoreError("Invalid mutable subagent V2 database.".to_owned()));
        }
        let mut serialized = serde_json::to_string_pretty(&database)
            .map_err(|e| SubagentRunStoreError(format!("Failed to serialize V2 store: {e}")))?;
        serialized.push('\n');
        if serialized.len() > MAX_SUBAGENT_RUN_STORE_BYTES {
            return Err(SubagentRunStoreError("Subagent V2 store exceeds maximum byte size.".to_owned()));
        }
        let raw_bytes = serialized.as_bytes().to_vec();
        guard.cache = None;
        let store_storage = guard.storage();
        let next_gen = store_storage.write(expected, &serialized).await?;
        let indexes = V2Indexes::build(&database);
        guard.cache = Some(CachedV2 { database, generation: next_gen, raw_bytes, indexes });
        Ok(())
    }

    async fn mutate_inner<F>(&self, guard: &mut V2Inner, mut transform: F) -> Result<(), SubagentRunStoreError>
    where
        F: FnMut(&CachedV2) -> Result<Option<MutableSubagentRunDatabaseV2>, SubagentRunStoreError>,
    {
        for attempt in 0..=MAX_NATIVE_GENERATION_CONFLICT_RETRIES {
            self.read_inner(guard, attempt > 0).await?;
            let (expected_gen, next_opt) = {
                let cached =
                    guard.cache.as_ref().ok_or_else(|| SubagentRunStoreError("V2 cache unavailable.".to_owned()))?;
                (cached.generation.clone(), transform(cached)?)
            };
            let Some(next) = next_opt else {
                return Ok(());
            };
            match self.write_inner(guard, &expected_gen, next).await {
                Ok(()) => return Ok(()),
                Err(err) if attempt < MAX_NATIVE_GENERATION_CONFLICT_RETRIES && err.0.contains("changed") => {
                    continue;
                }
                Err(err) => return Err(err),
            }
        }
        Err(SubagentRunStoreError("Subagent V2 storage could not merge a newer generation.".to_owned()))
    }

    fn require_initialized(guard: &V2Inner) -> Result<(), SubagentRunStoreError> {
        if !guard.initialized {
            return Err(SubagentRunStoreError("Subagent V2 storage is not initialized.".to_owned()));
        }
        Ok(())
    }

    fn project_run_effect_activity(guard: &V2Inner, run_id: &str, chat_id: &str) -> Vec<SubagentEffectActivityV1> {
        let Some(ref cached) = guard.cache else {
            return Vec::new();
        };
        let Some(indices) = cached.indexes.effects_by_run_id.get(run_id) else {
            return Vec::new();
        };
        let mut items: Vec<&DurableSubagentEffectV2> = indices
            .iter()
            .filter_map(|&idx| {
                let eff = &cached.database.effects[idx];
                if eff.chat_id != chat_id {
                    return None;
                }
                Some(guard.local_unknown_effects.get(&eff.effect_id).unwrap_or(eff))
            })
            .collect();
        items.sort_by(|a, b| a.updated_at.cmp(&b.updated_at).then_with(|| a.effect_id.cmp(&b.effect_id)));
        items.into_iter().map(project_durable_subagent_effect_activity_v1).collect()
    }

    pub async fn initialize(&self) -> Result<(), SubagentRunStoreError> {
        let mut guard = self.inner.lock().await;
        if guard.initialized {
            return Ok(());
        }
        let store_storage = guard.storage();
        let _ = store_storage.cleanup().await?;
        let restart_time = self.current_time();
        self.mutate_inner(&mut guard, |cached| {
            let db = &cached.database;
            let mut changed = false;
            let mut snapshots = Vec::with_capacity(db.snapshots.len());
            let mut changed_runs = HashMap::<String, SubagentRunSnapshotV2>::new();
            for snap in &db.snapshots {
                if let Some(interrupted) = interrupt_v2(snap, restart_time) {
                    changed = true;
                    changed_runs.insert(interrupted.run_id.clone(), interrupted.clone());
                    snapshots.push(interrupted);
                } else {
                    snapshots.push(snap.clone());
                }
            }
            let mut background_runs = Vec::with_capacity(db.background_runs.len());
            for bg in &db.background_runs {
                if let Some(interrupted) = changed_runs.get(&bg.snapshot.run_id) {
                    let mut next_bg = bg.clone();
                    next_bg.snapshot = interrupted.clone();
                    let next_seq = next_bg.events.last().map_or(1, |e| e.sequence + 1);
                    let ev = BackgroundSubagentEventV2 {
                        sequence: next_seq,
                        at: interrupted.updated_at,
                        kind: BackgroundSubagentEventKindV2::Reconciled,
                        state: interrupted.state,
                    };
                    if next_bg.events.len() >= MAX_BACKGROUND_EVENTS_V2 {
                        next_bg.events.remove(0);
                    }
                    next_bg.events.push(ev);
                    background_runs.push(next_bg);
                } else {
                    background_runs.push(bg.clone());
                }
            }
            let mut effects = db.effects.clone();
            let mut approvals = db.approvals.clone();
            let startup_unknown = subagent_effect_evidence_digest_v2("startup_reconciled_unknown");
            let startup_cancelled = subagent_effect_evidence_digest_v2("startup_reconciled_cancelled");
            let mut eff_changed = false;
            for eff in &mut effects {
                match eff.state {
                    DurableSubagentEffectStateV2::Prepared | DurableSubagentEffectStateV2::Authorized => {
                        eff_changed = true;
                        eff.state = DurableSubagentEffectStateV2::CancelledBeforeDispatch;
                        eff.updated_at = eff.updated_at.max(restart_time);
                        eff.terminal_digest = Some(startup_cancelled.clone());
                    }
                    DurableSubagentEffectStateV2::DispatchStarted => {
                        eff_changed = true;
                        eff.state = DurableSubagentEffectStateV2::Unknown;
                        eff.updated_at = eff.updated_at.max(restart_time);
                        eff.terminal_digest = Some(startup_unknown.clone());
                    }
                    _ => {}
                }
            }
            if eff_changed {
                changed = true;
                let eff_by_approval: HashMap<&str, &DurableSubagentEffectV2> =
                    effects.iter().map(|e| (e.approval_id.as_str(), e)).collect();
                for appr in &mut approvals {
                    if let Some(eff) = eff_by_approval.get(appr.approval_id.as_str()) {
                        appr.state = if eff.state == DurableSubagentEffectStateV2::CancelledBeforeDispatch {
                            DurableSubagentApprovalStateV2::Cancelled
                        } else {
                            DurableSubagentApprovalStateV2::Consumed
                        };
                        appr.updated_at = eff.updated_at;
                    }
                }
            }
            let workflows = db.workflows.as_ref().map(|wfs| {
                wfs.iter()
                    .map(|wf| {
                        let next = restart::workflow_after_restart(wf, restart_time);
                        changed |= next != *wf;
                        next
                    })
                    .collect()
            });
            if !changed {
                return Ok(None);
            }
            let mut next_db = db.clone();
            next_db.store_revision += 1;
            next_db.snapshots = snapshots;
            next_db.background_runs = background_runs;
            next_db.approvals = approvals;
            next_db.effects = effects;
            next_db.workflows = workflows;
            Ok(Some(next_db))
        })
        .await?;
        guard.initialized = true;
        Ok(())
    }

    pub async fn reserve_run(&self, run_id: &str) -> Result<(), SubagentRunStoreError> {
        if !is_safe_subagent_identifier(run_id) {
            return Err(SubagentRunStoreError("Invalid subagent V2 run reservation.".to_owned()));
        }
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        if guard.run_reservations.contains(run_id) {
            return Ok(());
        }
        self.read_inner(&mut guard, false).await?;
        let Some(cached) = guard.cache.as_ref() else {
            return Err(SubagentRunStoreError("Subagent run store cache not populated.".to_owned()));
        };
        if cached.indexes.snapshots_by_run_id.contains_key(run_id) {
            return Err(SubagentRunStoreError("Subagent V2 run identity was reused.".to_owned()));
        }
        if cached.database.snapshots.len() + guard.run_reservations.len() >= self.max_runs {
            return Err(SubagentRunStoreError(
                "Subagent V2 history is at capacity. Delete an older chat before starting more delegated work."
                    .to_owned(),
            ));
        }
        guard.run_reservations.insert(run_id.to_owned());
        Ok(())
    }

    pub async fn release_run_reservation(&self, run_id: &str) {
        let mut guard = self.inner.lock().await;
        guard.run_reservations.remove(run_id);
    }

    pub async fn upsert(
        &self,
        snapshot: SubagentRunSnapshotV2,
        manifest: SubagentPrivateRunManifestV2,
    ) -> Result<SubagentRunSnapshotV2, SubagentRunStoreError> {
        if validate_subagent_run_snapshot_v2(&snapshot).is_none() || !manifest_matches_snapshot(&manifest, &snapshot) {
            return Err(SubagentRunStoreError("Invalid subagent V2 run and manifest.".to_owned()));
        }
        // The caller goes on with the readable run.
        let (snap_clone, man_clone) = saved_run_and_manifest(&snapshot, &manifest)?;
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        if guard.deleted_chats.contains(&snapshot.chat_id) {
            return Err(SubagentRunStoreError("Subagent history is no longer available for this chat.".to_owned()));
        }
        let reservations_count = guard.run_reservations.len();
        let has_res = guard.run_reservations.contains(&snapshot.run_id);
        let max_runs = self.max_runs;
        let mut pending_deleted = false;
        let res = self
            .mutate_inner(&mut guard, |cached| {
                if cached.indexes.pending_deletion_set.contains(&snap_clone.chat_id) {
                    pending_deleted = true;
                    return Err(SubagentRunStoreError(
                        "Subagent history is no longer available for this chat.".to_owned(),
                    ));
                }
                let db = &cached.database;
                if let Some(&idx) = cached.indexes.snapshots_by_run_id.get(&snap_clone.run_id) {
                    let existing = &db.snapshots[idx];
                    let m_idx = cached.indexes.manifests_by_run_id[&snap_clone.run_id];
                    let existing_manifest = &db.manifests[m_idx];
                    if !same_subagent_run_snapshot_identity_v2(existing, &snap_clone)
                        || !manifest_progresses_validly(existing_manifest, &man_clone, snap_clone.state.is_terminal())
                    {
                        return Err(SubagentRunStoreError(
                            "Subagent V2 run identity or authority cannot change.".to_owned(),
                        ));
                    }
                    if snap_clone.revision <= existing.revision {
                        if existing == &snap_clone {
                            return Ok(None);
                        }
                        return Err(SubagentRunStoreError(
                            "Subagent V2 run revisions must increase monotonically.".to_owned(),
                        ));
                    }
                    if !v2_store_snapshot_progresses(existing, &snap_clone) {
                        return Err(SubagentRunStoreError("Subagent V2 lifecycle cannot move backward.".to_owned()));
                    }
                    if let Some(&bg_idx) = cached.indexes.background_by_run_id.get(&snap_clone.run_id)
                        && db.background_runs[bg_idx].snapshot != snap_clone
                    {
                        return Err(SubagentRunStoreError("Invalid mutable subagent V2 database.".to_owned()));
                    }
                } else if db.snapshots.len() + reservations_count - usize::from(has_res) >= max_runs {
                    return Err(SubagentRunStoreError(
                        "Subagent V2 history is at capacity. Delete an older chat before starting more delegated work."
                            .to_owned(),
                    ));
                }
                let mut next = db.clone();
                next.store_revision += 1;
                next.snapshots.retain(|s| s.run_id != snap_clone.run_id);
                next.snapshots.push(snap_clone.clone());
                sort_v2_snapshots_newest_first(&mut next.snapshots);
                next.manifests.retain(|m| m.run_id != snap_clone.run_id);
                next.manifests.insert(0, man_clone.clone());
                Ok(Some(next))
            })
            .await;
        if pending_deleted {
            guard.deleted_chats.insert(snapshot.chat_id.clone());
        }
        res?;
        guard.run_reservations.remove(&snapshot.run_id);
        Ok(snapshot)
    }

    pub async fn get(&self, run_id: &str) -> Result<Option<SubagentRunSnapshotV2>, SubagentRunStoreError> {
        if !is_safe_subagent_identifier(run_id) {
            return Ok(None);
        }
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        self.read_inner(&mut guard, false).await?;
        let Some(cached) = guard.cache.as_ref() else {
            return Err(SubagentRunStoreError("Subagent run store cache not populated.".to_owned()));
        };
        let Some(&idx) = cached.indexes.snapshots_by_run_id.get(run_id) else {
            return Ok(None);
        };
        let snap = &cached.database.snapshots[idx];
        if guard.deleted_chats.contains(&snap.chat_id) {
            return Ok(None);
        }
        Ok(Some(project_workflow_resumability(snap, cached, (self.workflow_resume_enabled)())))
    }

    pub async fn list_by_chat(&self, chat_id: &str) -> Result<Vec<SubagentRunSnapshotV2>, SubagentRunStoreError> {
        if !is_safe_subagent_identifier(chat_id) {
            return Ok(Vec::new());
        }
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        self.read_inner(&mut guard, false).await?;
        if guard.deleted_chats.contains(chat_id) {
            return Ok(Vec::new());
        }
        let Some(cached) = guard.cache.as_ref() else {
            return Err(SubagentRunStoreError("Subagent run store cache not populated.".to_owned()));
        };
        let Some(indices) = cached.indexes.snapshots_by_chat_id.get(chat_id) else {
            return Ok(Vec::new());
        };
        let enabled = (self.workflow_resume_enabled)();
        Ok(indices
            .iter()
            .map(|&i| project_workflow_resumability(&cached.database.snapshots[i], cached, enabled))
            .collect())
    }

    pub async fn get_with_effect_activity(
        &self,
        run_id: &str,
        chat_id: &str,
    ) -> Result<Option<(SubagentRunSnapshotV2, Vec<SubagentEffectActivityV1>)>, SubagentRunStoreError> {
        if !is_safe_subagent_identifier(run_id) || !is_safe_subagent_identifier(chat_id) {
            return Ok(None);
        }
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        self.read_inner(&mut guard, false).await?;
        if guard.deleted_chats.contains(chat_id) {
            return Ok(None);
        }
        let snap = {
            let Some(cached) = guard.cache.as_ref() else {
                return Err(SubagentRunStoreError("Subagent run store cache not populated.".to_owned()));
            };
            let Some(&idx) = cached.indexes.snapshots_by_run_id.get(run_id) else {
                return Ok(None);
            };
            let s = &cached.database.snapshots[idx];
            if s.chat_id != chat_id {
                return Ok(None);
            }
            project_workflow_resumability(s, cached, (self.workflow_resume_enabled)())
        };
        let effects = Self::project_run_effect_activity(&guard, run_id, chat_id);
        Ok(Some((snap, effects)))
    }

    pub async fn background_get(&self, run_id: &str) -> Result<Option<BackgroundSubagentRunV2>, SubagentRunStoreError> {
        if !is_safe_subagent_identifier(run_id) {
            return Ok(None);
        }
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        self.read_inner(&mut guard, false).await?;
        let Some(cached) = guard.cache.as_ref() else {
            return Err(SubagentRunStoreError("Subagent run store cache not populated.".to_owned()));
        };
        let Some(&idx) = cached.indexes.background_by_run_id.get(run_id) else {
            return Ok(None);
        };
        let bg = &cached.database.background_runs[idx];
        if guard.deleted_chats.contains(&bg.snapshot.chat_id) {
            return Ok(None);
        }
        Ok(Some(bg.clone()))
    }

    pub async fn background_list(&self) -> Result<Vec<BackgroundSubagentRunV2>, SubagentRunStoreError> {
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        self.read_inner(&mut guard, false).await?;
        let Some(cached) = guard.cache.as_ref() else {
            return Err(SubagentRunStoreError("Subagent run store cache not populated.".to_owned()));
        };
        Ok(cached
            .database
            .background_runs
            .iter()
            .filter(|b| !guard.deleted_chats.contains(&b.snapshot.chat_id))
            .cloned()
            .collect())
    }

    pub async fn background_put(
        &self,
        run: BackgroundSubagentRunV2,
        expected_revision: Option<u64>,
    ) -> Result<bool, SubagentRunStoreError> {
        if validate_background_subagent_run_v2(&run).is_none() || expected_revision == Some(0) {
            return Err(SubagentRunStoreError("Invalid private background lifecycle record.".to_owned()));
        }
        let run = saved_as_main_reads_it(&run, filter_saved_background_run, parse_background_subagent_run_v2)
            .ok_or_else(|| SubagentRunStoreError("Invalid private background lifecycle record.".to_owned()))?;
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        if guard.deleted_chats.contains(&run.snapshot.chat_id) {
            return Err(SubagentRunStoreError("Background lifecycle is no longer available for this chat.".to_owned()));
        }
        let max_runs = self.max_runs;
        let mut applied = false;
        let mut pending_deleted = false;
        let res = self
            .mutate_inner(&mut guard, |cached| {
                if cached.indexes.pending_deletion_set.contains(&run.snapshot.chat_id) {
                    pending_deleted = true;
                    return Err(SubagentRunStoreError(
                        "Background lifecycle is no longer available for this chat.".to_owned(),
                    ));
                }
                let db = &cached.database;
                let current =
                    cached.indexes.background_by_run_id.get(&run.snapshot.run_id).map(|&i| &db.background_runs[i]);
                let cas_ok = match expected_revision {
                    None => current.is_none() && !cached.indexes.snapshots_by_run_id.contains_key(&run.snapshot.run_id),
                    Some(exp) => current.is_some_and(|c| c.snapshot.revision == exp),
                };
                if !cas_ok {
                    applied = false;
                    return Ok(None);
                }
                let manifest = native_manifest_for_background(&run);
                if !manifest_matches_snapshot(&manifest, &run.snapshot) {
                    return Err(SubagentRunStoreError("Invalid mutable subagent V2 database.".to_owned()));
                }
                if let Some(cur) = current {
                    let s_idx = cached.indexes.snapshots_by_run_id[&run.snapshot.run_id];
                    let m_idx = cached.indexes.manifests_by_run_id[&run.snapshot.run_id];
                    let existing_snap = &db.snapshots[s_idx];
                    let existing_man = &db.manifests[m_idx];
                    let progresses = (run.snapshot.revision > existing_snap.revision
                        && v2_store_snapshot_progresses(existing_snap, &run.snapshot))
                        || is_valid_background_terminal_notice_delivery(cur, &run);
                    if !same_subagent_run_snapshot_identity_v2(existing_snap, &run.snapshot)
                        || !manifest_progresses_validly(existing_man, &manifest, run.snapshot.state.is_terminal())
                        || !progresses
                    {
                        return Err(SubagentRunStoreError(
                            "Background lifecycle identity or progression changed.".to_owned(),
                        ));
                    }
                } else if db.snapshots.len() >= max_runs {
                    return Err(SubagentRunStoreError("Subagent V2 history is at capacity.".to_owned()));
                }
                applied = true;
                let mut next = db.clone();
                next.store_revision += 1;
                next.snapshots.retain(|s| s.run_id != run.snapshot.run_id);
                next.snapshots.push(run.snapshot.clone());
                sort_v2_snapshots_newest_first(&mut next.snapshots);
                next.manifests.retain(|m| m.run_id != run.snapshot.run_id);
                next.manifests.insert(0, manifest);
                next.background_runs.retain(|b| b.snapshot.run_id != run.snapshot.run_id);
                next.background_runs.insert(0, run.clone());
                Ok(Some(next))
            })
            .await;
        if pending_deleted {
            guard.deleted_chats.insert(run.snapshot.chat_id.clone());
        }
        res?;
        Ok(applied)
    }

    pub async fn prepare_effect(
        &self,
        input: PrepareDurableSubagentEffectV2Input,
    ) -> Result<DurableSubagentEffectV2, SubagentRunStoreError> {
        if reparse_effect_input(&input, parse_prepare_durable_subagent_effect_v2_input).is_none() {
            return Err(SubagentRunStoreError("Invalid durable subagent V2 effect preparation.".to_owned()));
        }
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        let prepared_at = self.current_time();
        if input.expires_at <= prepared_at {
            return Err(SubagentRunStoreError("Durable subagent V2 approval is already expired.".to_owned()));
        }
        let deleted_locally = guard.deleted_chats.contains(&input.chat_id);
        let mut prepared_out: Option<DurableSubagentEffectV2> = None;
        self.mutate_inner(&mut guard, |cached| {
            if cached.indexes.pending_deletion_set.contains(&input.chat_id) || deleted_locally {
                return Err(SubagentRunStoreError("Subagent history is no longer available for this chat.".to_owned()));
            }
            let db = &cached.database;
            let manifest = cached.indexes.manifests_by_run_id.get(&input.run_id).map(|&i| &db.manifests[i]);
            let Some(manifest) = manifest else {
                return Err(SubagentRunStoreError(
                    "Durable subagent V2 effect ownership does not match its run.".to_owned(),
                ));
            };
            let auth_digest = manifest.authority.as_ref().map(subagent_authority_digest_v2);
            if manifest.provenance != SubagentManifestProvenanceV2::V2Native
                || manifest.chat_id != input.chat_id
                || manifest.child_id != input.child_id
                || auth_digest.as_deref() != Some(input.authority_digest.as_str())
            {
                return Err(SubagentRunStoreError(
                    "Durable subagent V2 effect ownership does not match its run.".to_owned(),
                ));
            }
            if db.effects.len() >= MAX_DURABLE_SUBAGENT_EFFECTS {
                return Err(SubagentRunStoreError("Durable subagent V2 effect history is at capacity.".to_owned()));
            }
            if input.approval_id == input.effect_id
                || cached.indexes.effects_by_id.contains_key(&input.effect_id)
                || cached.indexes.effects_by_approval_id.contains_key(&input.approval_id)
                || cached.indexes.effects_by_id.contains_key(&input.approval_id)
                || cached.indexes.approvals_by_id.contains_key(&input.effect_id)
                || cached.indexes.effects_by_run_and_tool.contains(&(input.run_id.clone(), input.tool_call_id.clone()))
            {
                return Err(SubagentRunStoreError("Durable subagent V2 effect identity was reused.".to_owned()));
            }
            let approval = DurableSubagentApprovalV2 {
                version: 1,
                approval_id: input.approval_id.clone(),
                effect_id: input.effect_id.clone(),
                run_id: input.run_id.clone(),
                chat_id: input.chat_id.clone(),
                child_id: input.child_id.clone(),
                tool_call_id: input.tool_call_id.clone(),
                tool_name: input.tool_name.clone(),
                state: DurableSubagentApprovalStateV2::Prepared,
                argument_digest: input.argument_digest.clone(),
                effect_digest: input.effect_digest.clone(),
                authority_digest: input.authority_digest.clone(),
                created_at: prepared_at,
                updated_at: prepared_at,
                expires_at: input.expires_at,
            };
            let effect = DurableSubagentEffectV2 {
                version: 1,
                effect_id: input.effect_id.clone(),
                approval_id: input.approval_id.clone(),
                run_id: input.run_id.clone(),
                chat_id: input.chat_id.clone(),
                child_id: input.child_id.clone(),
                tool_call_id: input.tool_call_id.clone(),
                tool_name: input.tool_name.clone(),
                effect_kind: input.effect_kind,
                state: DurableSubagentEffectStateV2::Prepared,
                argument_digest: input.argument_digest.clone(),
                effect_digest: input.effect_digest.clone(),
                authority_digest: input.authority_digest.clone(),
                prepared_at,
                updated_at: prepared_at,
                terminal_digest: None,
            };
            prepared_out = Some(effect.clone());
            let mut next = db.clone();
            next.store_revision += 1;
            next.approvals.push(approval);
            next.effects.push(effect);
            Ok(Some(next))
        })
        .await?;
        prepared_out.ok_or_else(|| SubagentRunStoreError("Prepared effect missing.".to_owned()))
    }

    async fn transition_effect(
        &self,
        owner: DurableSubagentEffectOwnerV2,
        expected_state: DurableSubagentEffectStateV2,
        next_state: DurableSubagentEffectStateV2,
        approval_state: DurableSubagentApprovalStateV2,
    ) -> Result<DurableSubagentEffectV2, SubagentRunStoreError> {
        parse_effect_owner(&owner)?;
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        let updated_at = self.current_time();
        let mut out: Option<DurableSubagentEffectV2> = None;
        let mut expired_before_dispatch = false;
        let explicit_cancelled = subagent_effect_evidence_digest_v2("cancelled_before_dispatch");
        self.mutate_inner(&mut guard, |cached| {
            let db = &cached.database;
            let Some(&e_idx) = cached.indexes.effects_by_id.get(&owner.effect_id) else {
                return Err(SubagentRunStoreError("Durable subagent V2 effect ownership mismatch.".to_owned()));
            };
            let eff = &db.effects[e_idx];
            if !effect_owner_matches(eff, &owner) {
                return Err(SubagentRunStoreError("Durable subagent V2 effect ownership mismatch.".to_owned()));
            }
            if eff.state != expected_state {
                return Err(SubagentRunStoreError(format!(
                    "Durable subagent V2 effect cannot move from {} to {}.",
                    effect_state_str(eff.state),
                    effect_state_str(next_state),
                )));
            }
            let Some(&a_idx) = cached.indexes.approvals_by_id.get(&owner.approval_id) else {
                return Err(SubagentRunStoreError("Invalid mutable subagent V2 database.".to_owned()));
            };
            let appr = &db.approvals[a_idx];
            if expected_state == DurableSubagentEffectStateV2::Prepared && appr.expires_at <= updated_at {
                return Err(SubagentRunStoreError(
                    "Durable subagent V2 approval expired before authorization.".to_owned(),
                ));
            }
            let mut next_db = db.clone();
            next_db.store_revision += 1;
            if expected_state == DurableSubagentEffectStateV2::Authorized && appr.expires_at <= updated_at {
                expired_before_dispatch = true;
                let mut next_eff = eff.clone();
                next_eff.state = DurableSubagentEffectStateV2::CancelledBeforeDispatch;
                next_eff.updated_at = eff.updated_at.max(updated_at);
                next_eff.terminal_digest = Some(explicit_cancelled.clone());
                let mut next_appr = appr.clone();
                next_appr.state = DurableSubagentApprovalStateV2::Cancelled;
                next_appr.updated_at = next_eff.updated_at;
                next_db.effects[e_idx] = next_eff.clone();
                next_db.approvals[a_idx] = next_appr;
                out = Some(next_eff);
                return Ok(Some(next_db));
            }
            let mut next_eff = eff.clone();
            next_eff.state = next_state;
            next_eff.updated_at = eff.updated_at.max(updated_at);
            let mut next_appr = appr.clone();
            next_appr.state = approval_state;
            next_appr.updated_at = next_eff.updated_at;
            next_db.effects[e_idx] = next_eff.clone();
            next_db.approvals[a_idx] = next_appr;
            out = Some(next_eff);
            Ok(Some(next_db))
        })
        .await?;
        if expired_before_dispatch {
            return Err(SubagentRunStoreError("Durable subagent V2 approval expired before dispatch.".to_owned()));
        }
        out.ok_or_else(|| SubagentRunStoreError("Transitioned effect missing.".to_owned()))
    }

    pub async fn authorize_effect(
        &self,
        owner: DurableSubagentEffectOwnerV2,
    ) -> Result<DurableSubagentEffectV2, SubagentRunStoreError> {
        self.transition_effect(
            owner,
            DurableSubagentEffectStateV2::Prepared,
            DurableSubagentEffectStateV2::Authorized,
            DurableSubagentApprovalStateV2::Authorized,
        )
        .await
    }

    pub async fn mark_effect_dispatch_started(
        &self,
        owner: DurableSubagentEffectOwnerV2,
    ) -> Result<DurableSubagentEffectV2, SubagentRunStoreError> {
        self.transition_effect(
            owner,
            DurableSubagentEffectStateV2::Authorized,
            DurableSubagentEffectStateV2::DispatchStarted,
            DurableSubagentApprovalStateV2::Consumed,
        )
        .await
    }

    pub async fn cancel_effect_before_dispatch(
        &self,
        owner: DurableSubagentEffectOwnerV2,
        unsent: Option<&McpToolCallNotSentError>,
    ) -> Result<DurableSubagentEffectV2, SubagentRunStoreError> {
        parse_effect_owner(&owner)?;
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        let updated_at = self.current_time();
        let explicit_cancelled = subagent_effect_evidence_digest_v2("cancelled_before_dispatch");
        let mut out: Option<DurableSubagentEffectV2> = None;
        self.mutate_inner(&mut guard, |cached| {
            let db = &cached.database;
            let Some(&e_idx) = cached.indexes.effects_by_id.get(&owner.effect_id) else {
                return Err(SubagentRunStoreError("Durable subagent V2 effect ownership mismatch.".to_owned()));
            };
            let eff = &db.effects[e_idx];
            if !effect_owner_matches(eff, &owner) {
                return Err(SubagentRunStoreError("Durable subagent V2 effect ownership mismatch.".to_owned()));
            }
            let proven_unsent = eff.state == DurableSubagentEffectStateV2::DispatchStarted
                && eff.effect_kind == DurableSubagentEffectKindV2::McpMutation
                && unsent.is_some();
            if eff.state != DurableSubagentEffectStateV2::Prepared
                && eff.state != DurableSubagentEffectStateV2::Authorized
                && !proven_unsent
            {
                return Err(SubagentRunStoreError(
                    "Durable subagent V2 effect cannot be cancelled after dispatch.".to_owned(),
                ));
            }
            let Some(&a_idx) = cached.indexes.approvals_by_id.get(&owner.approval_id) else {
                return Err(SubagentRunStoreError("Invalid mutable subagent V2 database.".to_owned()));
            };
            let mut next_eff = eff.clone();
            next_eff.state = DurableSubagentEffectStateV2::CancelledBeforeDispatch;
            next_eff.updated_at = eff.updated_at.max(updated_at);
            next_eff.terminal_digest = Some(explicit_cancelled.clone());
            let mut next_appr = db.approvals[a_idx].clone();
            next_appr.state = DurableSubagentApprovalStateV2::Cancelled;
            next_appr.updated_at = next_eff.updated_at;
            let mut next_db = db.clone();
            next_db.store_revision += 1;
            next_db.effects[e_idx] = next_eff.clone();
            next_db.approvals[a_idx] = next_appr;
            out = Some(next_eff);
            Ok(Some(next_db))
        })
        .await?;
        out.ok_or_else(|| SubagentRunStoreError("Cancelled effect missing.".to_owned()))
    }

    pub async fn finish_effect(
        &self,
        input: FinishDurableSubagentEffectV2Input,
    ) -> Result<DurableSubagentEffectV2, SubagentRunStoreError> {
        if reparse_effect_input(&input, parse_finish_durable_subagent_effect_v2_input).is_none() {
            return Err(SubagentRunStoreError("Invalid durable subagent V2 effect completion.".to_owned()));
        }
        let owner = DurableSubagentEffectOwnerV2 {
            approval_id: input.approval_id.clone(),
            effect_id: input.effect_id.clone(),
            run_id: input.run_id.clone(),
            chat_id: input.chat_id.clone(),
        };
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        self.read_inner(&mut guard, false).await?;
        if let Some(existing_unknown) = guard.local_unknown_effects.get(&input.effect_id).cloned() {
            if !effect_owner_matches(&existing_unknown, &owner) {
                return Err(SubagentRunStoreError("Durable subagent V2 effect ownership mismatch.".to_owned()));
            }
            return Ok(existing_unknown);
        }
        let updated_at = self.current_time();
        let mut dispatched: Option<DurableSubagentEffectV2> = None;
        let mut finished_out: Option<DurableSubagentEffectV2> = None;
        let res = self
            .mutate_inner(&mut guard, |cached| {
                let db = &cached.database;
                let Some(&e_idx) = cached.indexes.effects_by_id.get(&input.effect_id) else {
                    return Err(SubagentRunStoreError("Durable subagent V2 effect ownership mismatch.".to_owned()));
                };
                let eff = &db.effects[e_idx];
                if !effect_owner_matches(eff, &owner) {
                    return Err(SubagentRunStoreError("Durable subagent V2 effect ownership mismatch.".to_owned()));
                }
                if eff.state != DurableSubagentEffectStateV2::DispatchStarted {
                    return Err(SubagentRunStoreError(
                        "Durable subagent V2 effect must be dispatch-started before completion.".to_owned(),
                    ));
                }
                let Some(&a_idx) = cached.indexes.approvals_by_id.get(&input.approval_id) else {
                    return Err(SubagentRunStoreError("Invalid mutable subagent V2 database.".to_owned()));
                };
                dispatched = Some(eff.clone());
                let mut next_eff = eff.clone();
                next_eff.state = input.state;
                next_eff.updated_at = eff.updated_at.max(updated_at);
                next_eff.terminal_digest = Some(input.terminal_digest.clone());
                let mut next_appr = db.approvals[a_idx].clone();
                next_appr.updated_at = next_eff.updated_at;
                let mut next_db = db.clone();
                next_db.store_revision += 1;
                next_db.effects[e_idx] = next_eff.clone();
                next_db.approvals[a_idx] = next_appr;
                finished_out = Some(next_eff);
                Ok(Some(next_db))
            })
            .await;

        match res {
            Ok(()) => {
                guard.local_unknown_effects.remove(&input.effect_id);
                finished_out.ok_or_else(|| SubagentRunStoreError("Finished effect missing.".to_owned()))
            }
            Err(err) => {
                if let Some(disp) = dispatched {
                    let failure_time = self.current_time();
                    let unknown = DurableSubagentEffectV2 {
                        state: DurableSubagentEffectStateV2::Unknown,
                        updated_at: disp.updated_at.max(failure_time),
                        terminal_digest: Some(subagent_effect_evidence_digest_v2("terminal_write_failed_unknown")),
                        ..disp
                    };
                    let persisted_terminal = match self.read_inner(&mut guard, true).await {
                        Ok(()) => guard
                            .cache
                            .as_ref()
                            .and_then(|c| {
                                c.indexes.effects_by_id.get(&input.effect_id).map(|&i| &c.database.effects[i])
                            })
                            .is_some_and(|p| {
                                effect_owner_matches(p, &owner) && is_durable_subagent_effect_terminal_v2(p.state)
                            }),
                        Err(_) => false,
                    };
                    if !persisted_terminal {
                        guard.local_unknown_effects.insert(input.effect_id.clone(), unknown);
                    }
                }
                Err(err)
            }
        }
    }

    pub async fn get_effect(
        &self,
        owner: DurableSubagentEffectOwnerV2,
    ) -> Result<Option<DurableSubagentEffectV2>, SubagentRunStoreError> {
        if parse_effect_owner(&owner).is_err() {
            return Ok(None);
        }
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        self.read_inner(&mut guard, false).await?;
        if let Some(local) = guard.local_unknown_effects.get(&owner.effect_id) {
            return Ok(effect_owner_matches(local, &owner).then(|| local.clone()));
        }
        let Some(cached) = guard.cache.as_ref() else {
            return Err(SubagentRunStoreError("Subagent run store cache not populated.".to_owned()));
        };
        let Some(&idx) = cached.indexes.effects_by_id.get(&owner.effect_id) else {
            return Ok(None);
        };
        let eff = &cached.database.effects[idx];
        Ok(effect_owner_matches(eff, &owner).then(|| eff.clone()))
    }

    pub async fn list_effects_by_chat(
        &self,
        chat_id: &str,
    ) -> Result<Vec<DurableSubagentEffectV2>, SubagentRunStoreError> {
        if !is_safe_subagent_identifier(chat_id) {
            return Ok(Vec::new());
        }
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        if guard.deleted_chats.contains(chat_id) {
            return Ok(Vec::new());
        }
        self.read_inner(&mut guard, false).await?;
        let Some(cached) = guard.cache.as_ref() else {
            return Err(SubagentRunStoreError("Subagent run store cache not populated.".to_owned()));
        };
        let Some(indices) = cached.indexes.effects_by_chat_id.get(chat_id) else {
            return Ok(Vec::new());
        };
        Ok(indices
            .iter()
            .map(|&i| {
                let eff = &cached.database.effects[i];
                guard.local_unknown_effects.get(&eff.effect_id).cloned().unwrap_or_else(|| eff.clone())
            })
            .collect())
    }

    pub async fn list_effect_activity_for_run(
        &self,
        run_id: &str,
        chat_id: &str,
    ) -> Result<Vec<SubagentEffectActivityV1>, SubagentRunStoreError> {
        if !is_safe_subagent_identifier(run_id) || !is_safe_subagent_identifier(chat_id) {
            return Ok(Vec::new());
        }
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        self.read_inner(&mut guard, false).await?;
        let Some(cached) = guard.cache.as_ref() else {
            return Err(SubagentRunStoreError("Subagent run store cache not populated.".to_owned()));
        };
        let Some(&idx) = cached.indexes.snapshots_by_run_id.get(run_id) else {
            return Ok(Vec::new());
        };
        let snap = &cached.database.snapshots[idx];
        if snap.chat_id != chat_id || guard.deleted_chats.contains(chat_id) {
            return Ok(Vec::new());
        }
        Ok(Self::project_run_effect_activity(&guard, run_id, chat_id))
    }

    pub async fn preflight_chat_deletion(&self, chat_id: &str) -> Result<(), SubagentRunStoreError> {
        if !is_safe_subagent_identifier(chat_id) {
            return Err(SubagentRunStoreError("Invalid subagent V2 chat deletion.".to_owned()));
        }
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        self.read_inner(&mut guard, false).await?;
        let Some(cached) = guard.cache.as_ref() else {
            return Err(SubagentRunStoreError("Subagent run store cache not populated.".to_owned()));
        };
        if let Some(indices) = cached.indexes.effects_by_chat_id.get(chat_id) {
            for &idx in indices {
                let eff = &cached.database.effects[idx];
                if !guard.local_unknown_effects.contains_key(&eff.effect_id)
                    && !is_durable_subagent_effect_terminal_v2(eff.state)
                {
                    return Err(SubagentRunStoreError(
                        "Subagent V2 chat has active durable effects and cannot be deleted.".to_owned(),
                    ));
                }
            }
        }
        Ok(())
    }

    pub async fn delete_chat(&self, chat_id: &str) -> Result<(), SubagentRunStoreError> {
        if !is_safe_subagent_identifier(chat_id) {
            return Ok(());
        }
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        guard.deleted_chats.insert(chat_id.to_owned());
        guard.local_deletion_attempts.insert(chat_id.to_owned());
        let local_unknowns: HashSet<String> = guard.local_unknown_effects.keys().cloned().collect();
        let res = self
            .mutate_inner(&mut guard, |cached| {
                let db = &cached.database;
                if let Some(indices) = cached.indexes.effects_by_chat_id.get(chat_id) {
                    for &idx in indices {
                        let eff = &db.effects[idx];
                        if !local_unknowns.contains(&eff.effect_id)
                            && !is_durable_subagent_effect_terminal_v2(eff.state)
                        {
                            return Err(SubagentRunStoreError(
                                "Subagent V2 chat has active durable effects and cannot be deleted.".to_owned(),
                            ));
                        }
                    }
                }
                let mut next = db.clone();
                let had_pending = cached.indexes.pending_deletion_set.contains(chat_id);
                next.snapshots.retain(|s| s.chat_id != chat_id);
                next.manifests.retain(|m| m.chat_id != chat_id);
                next.approvals.retain(|a| a.chat_id != chat_id);
                next.effects.retain(|e| e.chat_id != chat_id);
                next.background_runs.retain(|b| b.snapshot.chat_id != chat_id);
                next.acceptance_records.retain(|r| r.chat_id != chat_id);
                if let Some(ref mut wfs) = next.workflows {
                    wfs.retain(|w| w.chat_id != chat_id);
                }
                if !had_pending {
                    if next.pending_chat_deletions.len() >= MAX_SUBAGENT_CHAT_TOMBSTONES {
                        return Err(SubagentRunStoreError(
                            "Too many subagent V2 history deletions are pending.".to_owned(),
                        ));
                    }
                    next.pending_chat_deletions.push(chat_id.to_owned());
                }
                if next.snapshots.len() == db.snapshots.len()
                    && next.acceptance_records.len() == db.acceptance_records.len()
                    && next.workflows == db.workflows
                    && had_pending
                {
                    return Ok(None);
                }
                next.store_revision += 1;
                Ok(Some(next))
            })
            .await;

        match res {
            Ok(()) => {
                guard.local_unknown_effects.retain(|_, e| e.chat_id != chat_id);
                guard.local_deletion_attempts.remove(chat_id);
                Ok(())
            }
            Err(err) => {
                if err.0.contains("active durable effects") {
                    guard.deleted_chats.remove(chat_id);
                    guard.local_deletion_attempts.remove(chat_id);
                } else {
                    guard.local_deletion_attempts.remove(chat_id);
                }
                Err(err)
            }
        }
    }

    pub async fn pending_chat_deletions(&self) -> Result<Vec<String>, SubagentRunStoreError> {
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        self.read_inner(&mut guard, false).await?;
        let Some(cached) = guard.cache.as_ref() else {
            return Err(SubagentRunStoreError("Subagent run store cache not populated.".to_owned()));
        };
        Ok(cached.database.pending_chat_deletions.clone())
    }

    pub async fn complete_chat_deletion(&self, chat_id: &str) -> Result<(), SubagentRunStoreError> {
        if !is_safe_subagent_identifier(chat_id) {
            return Ok(());
        }
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        self.mutate_inner(&mut guard, |cached| {
            let db = &cached.database;
            if !db.pending_chat_deletions.iter().any(|c| c == chat_id) {
                return Ok(None);
            }
            let mut next = db.clone();
            next.store_revision += 1;
            next.pending_chat_deletions.retain(|c| c != chat_id);
            Ok(Some(next))
        })
        .await?;
        guard.deleted_chats.remove(chat_id);
        guard.local_deletion_attempts.remove(chat_id);
        Ok(())
    }

    pub async fn update_v1_checkpoint(
        &self,
        checkpoint: SubagentRunStoreV1CheckpointV2,
    ) -> Result<(), SubagentRunStoreError> {
        if !is_subagent_run_store_generation(&checkpoint.source_generation)
            || !is_sha256_hex(&checkpoint.source_sha256)
            || (checkpoint.source == MigrationSourceV2::Missing && checkpoint.source_generation != "missing")
            || (checkpoint.source == MigrationSourceV2::V1 && checkpoint.source_generation == "missing")
        {
            return Err(SubagentRunStoreError("Invalid subagent V1 checkpoint.".to_owned()));
        }
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        self.mutate_inner(&mut guard, |cached| {
            let db = &cached.database;
            if db.migration.source == checkpoint.source
                && db.migration.source_generation == checkpoint.source_generation
                && db.migration.source_sha256 == checkpoint.source_sha256
            {
                return Ok(None);
            }
            let mut next = db.clone();
            next.store_revision += 1;
            next.migration.source = checkpoint.source;
            next.migration.source_generation = checkpoint.source_generation.clone();
            next.migration.source_sha256 = checkpoint.source_sha256.clone();
            Ok(Some(next))
        })
        .await
    }

    pub async fn upsert_acceptance_record(
        &self,
        record: SubagentAcceptanceRecordV2,
    ) -> Result<SubagentAcceptanceRecordV2, SubagentRunStoreError> {
        if validate_acceptance_record_v2(&record).is_none() {
            return Err(SubagentRunStoreError("Invalid subagent V2 acceptance record.".to_owned()));
        }
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        if guard.deleted_chats.contains(&record.chat_id) {
            return Err(SubagentRunStoreError("Subagent V2 chat was deleted.".to_owned()));
        }
        let rec_clone = record.clone();
        self.mutate_inner(&mut guard, |cached| {
            if cached.indexes.pending_deletion_set.contains(&rec_clone.chat_id) {
                return Err(SubagentRunStoreError("Subagent V2 chat was deleted.".to_owned()));
            }
            let db = &cached.database;
            if let Some(&idx) = cached.indexes.acceptance_by_run_id.get(&rec_clone.run_id) {
                let existing = &db.acceptance_records[idx];
                if existing == &rec_clone {
                    return Ok(None);
                }
                if !acceptance_record_is_monotonic(existing, &rec_clone) {
                    return Err(SubagentRunStoreError(
                        "Subagent V2 acceptance record moved backward or changed identity.".to_owned(),
                    ));
                }
            }
            if let Some(&s_idx) = cached.indexes.snapshots_by_run_id.get(&rec_clone.run_id) {
                let snap = &db.snapshots[s_idx];
                if snap.chat_id != rec_clone.chat_id || snap.workspace_id != rec_clone.workspace_id {
                    return Err(SubagentRunStoreError(
                        "Subagent V2 acceptance record does not match snapshot owner.".to_owned(),
                    ));
                }
            }
            let mut next = db.clone();
            next.store_revision += 1;
            next.acceptance_records.retain(|r| r.run_id != rec_clone.run_id);
            next.acceptance_records.insert(0, rec_clone.clone());
            next.acceptance_records.truncate(MAX_SUBAGENT_ACCEPTANCE_RECORDS);
            Ok(Some(next))
        })
        .await?;
        Ok(record)
    }

    pub async fn get_acceptance_record(
        &self,
        run_id: &str,
    ) -> Result<Option<SubagentAcceptanceRecordV2>, SubagentRunStoreError> {
        if !is_safe_subagent_identifier(run_id) {
            return Ok(None);
        }
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        self.read_inner(&mut guard, false).await?;
        let Some(cached) = guard.cache.as_ref() else {
            return Err(SubagentRunStoreError("Subagent run store cache not populated.".to_owned()));
        };
        let Some(&idx) = cached.indexes.acceptance_by_run_id.get(run_id) else {
            return Ok(None);
        };
        let rec = &cached.database.acceptance_records[idx];
        Ok((!guard.deleted_chats.contains(&rec.chat_id)).then(|| rec.clone()))
    }

    pub async fn list_acceptance_records_by_chat(
        &self,
        chat_id: &str,
    ) -> Result<Vec<SubagentAcceptanceRecordV2>, SubagentRunStoreError> {
        if !is_safe_subagent_identifier(chat_id) {
            return Ok(Vec::new());
        }
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        if guard.deleted_chats.contains(chat_id) {
            return Ok(Vec::new());
        }
        self.read_inner(&mut guard, false).await?;
        let Some(cached) = guard.cache.as_ref() else {
            return Err(SubagentRunStoreError("Subagent run store cache not populated.".to_owned()));
        };
        Ok(cached.database.acceptance_records.iter().filter(|r| r.chat_id == chat_id).cloned().collect())
    }

    pub async fn upsert_workflow_run(
        &self,
        record: WorkflowRunRecordV2,
    ) -> Result<WorkflowRunRecordV2, SubagentRunStoreError> {
        if validate_workflow_run_record_v2(&record).is_none() {
            return Err(SubagentRunStoreError("Invalid subagent V2 workflow record.".to_owned()));
        }
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        if guard.deleted_chats.contains(&record.chat_id) {
            return Err(SubagentRunStoreError("Subagent V2 chat was deleted.".to_owned()));
        }
        let now = self.current_time();
        let mut persisted = record.clone();
        self.mutate_inner(&mut guard, |cached| {
            if cached.indexes.pending_deletion_set.contains(&record.chat_id) {
                return Err(SubagentRunStoreError("Subagent V2 chat was deleted.".to_owned()));
            }
            let db = &cached.database;
            let mut next_rec = record.clone();
            if let Some(&idx) = cached.indexes.workflows_by_id.get(&record.workflow_id) {
                let existing = &db.workflows.as_deref().unwrap_or(&[])[idx];
                if existing.chat_id != record.chat_id || existing.workspace_id != record.workspace_id {
                    return Err(SubagentRunStoreError(
                        "Subagent V2 workflow record changed chat or workspace owner.".to_owned(),
                    ));
                }
                if let Some(ref claim) = existing.active_claim
                    && claim.expires_at > now
                {
                    match next_rec.active_claim {
                        None => next_rec.active_claim = Some(claim.clone()),
                        Some(ref incoming) if incoming.claim_id != claim.claim_id => {
                            return Err(SubagentRunStoreError(
                                "Subagent V2 workflow record cannot overwrite an active resume claim.".to_owned(),
                            ));
                        }
                        _ => {}
                    }
                }
                if existing == &next_rec {
                    persisted = existing.clone();
                    return Ok(None);
                }
            }
            persisted = next_rec.clone();
            let mut wfs = db.workflows.clone().unwrap_or_default();
            wfs.retain(|w| w.workflow_id != next_rec.workflow_id);
            wfs.insert(0, next_rec);
            wfs.truncate(MAX_STORED_WORKFLOW_RUNS_V2);
            let mut next_db = db.clone();
            next_db.store_revision += 1;
            next_db.workflows = Some(wfs);
            Ok(Some(next_db))
        })
        .await?;
        Ok(persisted)
    }

    pub async fn get_workflow_run(
        &self,
        workflow_id: &str,
    ) -> Result<Option<WorkflowRunRecordV2>, SubagentRunStoreError> {
        if !is_safe_subagent_identifier(workflow_id) {
            return Ok(None);
        }
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        self.read_inner(&mut guard, false).await?;
        let Some(cached) = guard.cache.as_ref() else {
            return Err(SubagentRunStoreError("Subagent run store cache not populated.".to_owned()));
        };
        let Some(&idx) = cached.indexes.workflows_by_id.get(workflow_id) else {
            return Ok(None);
        };
        let wf = &cached.database.workflows.as_deref().unwrap_or(&[])[idx];
        Ok((!guard.deleted_chats.contains(&wf.chat_id)).then(|| wf.clone()))
    }

    /// `listWorkflowRunsByChat`: newest first, ties by workflow id.
    pub async fn list_workflow_runs_by_chat(
        &self,
        chat_id: &str,
    ) -> Result<Vec<WorkflowRunRecordV2>, SubagentRunStoreError> {
        if !is_safe_subagent_identifier(chat_id) {
            return Ok(Vec::new());
        }
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        if guard.deleted_chats.contains(chat_id) {
            return Ok(Vec::new());
        }
        self.read_inner(&mut guard, false).await?;
        let Some(cached) = guard.cache.as_ref() else {
            return Err(SubagentRunStoreError("Subagent run store cache not populated.".to_owned()));
        };
        let mut list: Vec<WorkflowRunRecordV2> = cached
            .database
            .workflows
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .filter(|w| w.chat_id == chat_id)
            .cloned()
            .collect();
        list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.workflow_id.cmp(&b.workflow_id)));
        Ok(list)
    }

    pub async fn claim_workflow_resume(
        &self,
        input: ClaimWorkflowResumeInput,
    ) -> Result<ClaimWorkflowResumeOutcome, SubagentRunStoreError> {
        if !is_safe_subagent_identifier(&input.workflow_id)
            || !is_safe_subagent_identifier(&input.chat_id)
            || !is_safe_subagent_identifier(&input.claim_id)
            || !is_safe_subagent_identifier(&input.owner_id)
        {
            return Ok(ClaimWorkflowResumeOutcome::NotFound);
        }
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        if guard.deleted_chats.contains(&input.chat_id) {
            return Ok(ClaimWorkflowResumeOutcome::Deleted);
        }
        let now = self.current_time();
        let mut outcome = ClaimWorkflowResumeOutcome::NotFound;
        self.mutate_inner(&mut guard, |cached| {
            if cached.indexes.pending_deletion_set.contains(&input.chat_id) {
                outcome = ClaimWorkflowResumeOutcome::Deleted;
                return Ok(None);
            }
            let db = &cached.database;
            let Some(&idx) = cached.indexes.workflows_by_id.get(&input.workflow_id) else {
                outcome = ClaimWorkflowResumeOutcome::NotFound;
                return Ok(None);
            };
            let existing = &db.workflows.as_deref().unwrap_or(&[])[idx];
            if existing.chat_id != input.chat_id {
                outcome = ClaimWorkflowResumeOutcome::NotFound;
                return Ok(None);
            }
            if existing.active_claim.as_ref().is_some_and(|c| c.expires_at > now) {
                outcome = ClaimWorkflowResumeOutcome::Busy;
                return Ok(None);
            }
            let ttl = input.ttl_ms.unwrap_or(DEFAULT_WORKFLOW_CLAIM_TTL_MS).clamp(1_000, 2 * 60 * 60 * 1_000);
            let mut updated = existing.clone();
            updated.active_claim = Some(WorkflowResumeClaimV2 {
                claim_id: input.claim_id.clone(),
                owner_id: input.owner_id.clone(),
                claimed_at: now,
                expires_at: now + ttl,
            });
            outcome = ClaimWorkflowResumeOutcome::Claimed(updated.clone());
            let mut wfs = db.workflows.clone().unwrap_or_default();
            wfs[idx] = updated;
            let mut next_db = db.clone();
            next_db.store_revision += 1;
            next_db.workflows = Some(wfs);
            Ok(Some(next_db))
        })
        .await?;
        Ok(outcome)
    }

    pub async fn release_workflow_resume_claim(
        &self,
        workflow_id: &str,
        claim_id: &str,
    ) -> Result<bool, SubagentRunStoreError> {
        if !is_safe_subagent_identifier(workflow_id) || !is_safe_subagent_identifier(claim_id) {
            return Ok(false);
        }
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        let mut released = false;
        self.mutate_inner(&mut guard, |cached| {
            let db = &cached.database;
            let Some(&idx) = cached.indexes.workflows_by_id.get(workflow_id) else {
                return Ok(None);
            };
            let existing = &db.workflows.as_deref().unwrap_or(&[])[idx];
            if existing.active_claim.as_ref().is_none_or(|c| c.claim_id != claim_id) {
                return Ok(None);
            }
            let mut updated = existing.clone();
            updated.active_claim = None;
            released = true;
            let mut wfs = db.workflows.clone().unwrap_or_default();
            wfs[idx] = updated;
            let mut next_db = db.clone();
            next_db.store_revision += 1;
            next_db.workflows = Some(wfs);
            Ok(Some(next_db))
        })
        .await?;
        Ok(released)
    }

    pub async fn flush(&self) -> Result<(), SubagentRunStoreError> {
        let _guard = self.inner.lock().await;
        Ok(())
    }

    pub async fn close(&self) -> Result<(), SubagentRunStoreError> {
        let guard = self.inner.lock().await;
        if let Some(ref s) = guard.storage {
            s.close().await?;
        }
        Ok(())
    }
}

fn effect_state_str(s: DurableSubagentEffectStateV2) -> &'static str {
    match s {
        DurableSubagentEffectStateV2::Prepared => "prepared",
        DurableSubagentEffectStateV2::Authorized => "authorized",
        DurableSubagentEffectStateV2::DispatchStarted => "dispatch_started",
        DurableSubagentEffectStateV2::Completed => "completed",
        DurableSubagentEffectStateV2::RemoteError => "remote_error",
        DurableSubagentEffectStateV2::CancelledBeforeDispatch => "cancelled_before_dispatch",
        DurableSubagentEffectStateV2::Unknown => "unknown",
    }
}

impl PendingChatDeletionStore for SubagentRunStoreV2 {
    fn pending_chat_deletions_box(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<String>, SubagentRunStoreError>> + Send + '_>> {
        Box::pin(self.pending_chat_deletions())
    }
    fn complete_chat_deletion_box<'a>(
        &'a self,
        chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + 'a>> {
        Box::pin(self.complete_chat_deletion(chat_id))
    }
}

// ============================================================================
// Dispatcher & Production Selector
// ============================================================================

/// Explicit store selection (`"v1"` rollback vs `"v2"` canonical).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentRunStoreSelection {
    V1,
    V2,
}

/// Snapshot projection mode on reads (`"v1"` vs `"native"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentRunStoreProjection {
    V1,
    Native,
}

pub type AsyncHook =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send>> + Send + Sync>;
pub type ChatDeleteHook =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send>> + Send + Sync>;

/// Abstract V1 backend used by `SubagentRunStoreDispatcher` (implemented by `SubagentRunStoreV1`
/// and test doubles).
pub trait SubagentRunStoreV1Backend: Send + Sync {
    fn initialize(&self) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + '_>>;
    fn upsert(
        &self,
        snapshot: SubagentRunSnapshotV1,
    ) -> Pin<Box<dyn Future<Output = Result<SubagentRunSnapshotV1, SubagentRunStoreError>> + Send + '_>>;
    fn get<'a>(
        &'a self,
        run_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<SubagentRunSnapshotV1>, SubagentRunStoreError>> + Send + 'a>>;
    #[allow(clippy::type_complexity)]
    fn get_with_effect_activity<'a>(
        &'a self,
        run_id: &'a str,
        chat_id: &'a str,
    ) -> Pin<
        Box<
            dyn Future<
                    Output = Result<
                        Option<(SubagentRunSnapshotV1, Vec<SubagentEffectActivityV1>)>,
                        SubagentRunStoreError,
                    >,
                > + Send
                + 'a,
        >,
    >;
    fn list_by_chat<'a>(
        &'a self,
        chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<SubagentRunSnapshotV1>, SubagentRunStoreError>> + Send + 'a>>;
    fn delete_chat<'a>(
        &'a self,
        chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + 'a>>;
    fn pending_chat_deletions(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<String>, SubagentRunStoreError>> + Send + '_>>;
    fn complete_chat_deletion<'a>(
        &'a self,
        chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + 'a>>;
    fn flush(&self) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + '_>>;
    fn close(&self) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + '_>>;
}

impl SubagentRunStoreV1Backend for SubagentRunStoreV1 {
    fn initialize(&self) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + '_>> {
        Box::pin(SubagentRunStoreV1::initialize(self))
    }
    fn upsert(
        &self,
        snapshot: SubagentRunSnapshotV1,
    ) -> Pin<Box<dyn Future<Output = Result<SubagentRunSnapshotV1, SubagentRunStoreError>> + Send + '_>> {
        Box::pin(SubagentRunStoreV1::upsert(self, snapshot))
    }
    fn get<'a>(
        &'a self,
        run_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<SubagentRunSnapshotV1>, SubagentRunStoreError>> + Send + 'a>> {
        Box::pin(SubagentRunStoreV1::get(self, run_id))
    }
    fn get_with_effect_activity<'a>(
        &'a self,
        run_id: &'a str,
        chat_id: &'a str,
    ) -> Pin<
        Box<
            dyn Future<
                    Output = Result<
                        Option<(SubagentRunSnapshotV1, Vec<SubagentEffectActivityV1>)>,
                        SubagentRunStoreError,
                    >,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(SubagentRunStoreV1::get_with_effect_activity(self, run_id, chat_id))
    }
    fn list_by_chat<'a>(
        &'a self,
        chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<SubagentRunSnapshotV1>, SubagentRunStoreError>> + Send + 'a>> {
        Box::pin(SubagentRunStoreV1::list_by_chat(self, chat_id))
    }
    fn delete_chat<'a>(
        &'a self,
        chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + 'a>> {
        Box::pin(SubagentRunStoreV1::delete_chat(self, chat_id))
    }
    fn pending_chat_deletions(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<String>, SubagentRunStoreError>> + Send + '_>> {
        Box::pin(SubagentRunStoreV1::pending_chat_deletions(self))
    }
    fn complete_chat_deletion<'a>(
        &'a self,
        chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + 'a>> {
        Box::pin(SubagentRunStoreV1::complete_chat_deletion(self, chat_id))
    }
    fn flush(&self) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + '_>> {
        Box::pin(SubagentRunStoreV1::flush(self))
    }
    fn close(&self) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + '_>> {
        Box::pin(SubagentRunStoreV1::close(self))
    }
}

/// Abstract V2 backend used by `SubagentRunStoreDispatcher`.
pub trait SubagentRunStoreV2Backend: Send + Sync {
    fn initialize(&self) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + '_>>;
    fn upsert(
        &self,
        snapshot: SubagentRunSnapshotV2,
        manifest: SubagentPrivateRunManifestV2,
    ) -> Pin<Box<dyn Future<Output = Result<SubagentRunSnapshotV2, SubagentRunStoreError>> + Send + '_>>;
    fn get<'a>(
        &'a self,
        run_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<SubagentRunSnapshotV2>, SubagentRunStoreError>> + Send + 'a>>;
    #[allow(clippy::type_complexity)]
    fn get_with_effect_activity<'a>(
        &'a self,
        run_id: &'a str,
        chat_id: &'a str,
    ) -> Pin<
        Box<
            dyn Future<
                    Output = Result<
                        Option<(SubagentRunSnapshotV2, Vec<SubagentEffectActivityV1>)>,
                        SubagentRunStoreError,
                    >,
                > + Send
                + 'a,
        >,
    >;
    fn list_by_chat<'a>(
        &'a self,
        chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<SubagentRunSnapshotV2>, SubagentRunStoreError>> + Send + 'a>>;
    fn preflight_chat_deletion<'a>(
        &'a self,
        chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + 'a>>;
    fn delete_chat<'a>(
        &'a self,
        chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + 'a>>;
    fn pending_chat_deletions(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<String>, SubagentRunStoreError>> + Send + '_>>;
    fn complete_chat_deletion<'a>(
        &'a self,
        chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + 'a>>;
    fn flush(&self) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + '_>>;
    fn close(&self) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + '_>>;
}

impl SubagentRunStoreV2Backend for SubagentRunStoreV2 {
    fn initialize(&self) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + '_>> {
        Box::pin(SubagentRunStoreV2::initialize(self))
    }
    fn upsert(
        &self,
        snapshot: SubagentRunSnapshotV2,
        manifest: SubagentPrivateRunManifestV2,
    ) -> Pin<Box<dyn Future<Output = Result<SubagentRunSnapshotV2, SubagentRunStoreError>> + Send + '_>> {
        Box::pin(SubagentRunStoreV2::upsert(self, snapshot, manifest))
    }
    fn get<'a>(
        &'a self,
        run_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<SubagentRunSnapshotV2>, SubagentRunStoreError>> + Send + 'a>> {
        Box::pin(SubagentRunStoreV2::get(self, run_id))
    }
    fn get_with_effect_activity<'a>(
        &'a self,
        run_id: &'a str,
        chat_id: &'a str,
    ) -> Pin<
        Box<
            dyn Future<
                    Output = Result<
                        Option<(SubagentRunSnapshotV2, Vec<SubagentEffectActivityV1>)>,
                        SubagentRunStoreError,
                    >,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(SubagentRunStoreV2::get_with_effect_activity(self, run_id, chat_id))
    }
    fn list_by_chat<'a>(
        &'a self,
        chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<SubagentRunSnapshotV2>, SubagentRunStoreError>> + Send + 'a>> {
        Box::pin(SubagentRunStoreV2::list_by_chat(self, chat_id))
    }
    fn preflight_chat_deletion<'a>(
        &'a self,
        chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + 'a>> {
        Box::pin(SubagentRunStoreV2::preflight_chat_deletion(self, chat_id))
    }
    fn delete_chat<'a>(
        &'a self,
        chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + 'a>> {
        Box::pin(SubagentRunStoreV2::delete_chat(self, chat_id))
    }
    fn pending_chat_deletions(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<String>, SubagentRunStoreError>> + Send + '_>> {
        Box::pin(SubagentRunStoreV2::pending_chat_deletions(self))
    }
    fn complete_chat_deletion<'a>(
        &'a self,
        chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + 'a>> {
        Box::pin(SubagentRunStoreV2::complete_chat_deletion(self, chat_id))
    }
    fn flush(&self) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + '_>> {
        Box::pin(SubagentRunStoreV2::flush(self))
    }
    fn close(&self) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + '_>> {
        Box::pin(SubagentRunStoreV2::close(self))
    }
}

/// Configuration for `SubagentRunStoreDispatcher`.
pub struct SubagentRunStoreDispatcherOptions {
    pub selection: SubagentRunStoreSelection,
    pub projection: SubagentRunStoreProjection,
    pub v1: Arc<dyn SubagentRunStoreV1Backend>,
    pub v2: Arc<dyn SubagentRunStoreV2Backend>,
    pub v2_concrete: Option<Arc<SubagentRunStoreV2>>,
    pub prepare_v2: Option<AsyncHook>,
    pub checkpoint_v1_mutation: Option<AsyncHook>,
    pub delete_chat_transcripts: Option<ChatDeleteHook>,
    pub delete_chat_fork_overflows: Option<ChatDeleteHook>,
}

/// Explicit V1/V2 run-store dispatcher (`createSubagentRunStoreDispatcher`).
pub struct SubagentRunStoreDispatcher {
    selection: SubagentRunStoreSelection,
    projection: SubagentRunStoreProjection,
    v1: Arc<dyn SubagentRunStoreV1Backend>,
    v2: Arc<dyn SubagentRunStoreV2Backend>,
    v2_concrete: Option<Arc<SubagentRunStoreV2>>,
    prepare_v2: Option<AsyncHook>,
    checkpoint_v1_mutation: Option<AsyncHook>,
    delete_chat_transcripts: Option<ChatDeleteHook>,
    delete_chat_fork_overflows: Option<ChatDeleteHook>,
}

impl SubagentRunStoreDispatcher {
    pub fn new(options: SubagentRunStoreDispatcherOptions) -> Self {
        Self {
            selection: options.selection,
            projection: options.projection,
            v1: options.v1,
            v2: options.v2,
            v2_concrete: options.v2_concrete,
            prepare_v2: options.prepare_v2,
            checkpoint_v1_mutation: options.checkpoint_v1_mutation,
            delete_chat_transcripts: options.delete_chat_transcripts,
            delete_chat_fork_overflows: options.delete_chat_fork_overflows,
        }
    }

    pub fn selection(&self) -> SubagentRunStoreSelection {
        self.selection
    }

    pub fn v2_store(&self) -> Option<&Arc<SubagentRunStoreV2>> {
        if self.selection == SubagentRunStoreSelection::V2 { self.v2_concrete.as_ref() } else { None }
    }

    fn project_v2(&self, snapshot: SubagentRunSnapshotV2) -> SubagentRunSnapshot {
        match self.projection {
            SubagentRunStoreProjection::V1 => {
                SubagentRunSnapshot::V1(Box::new(project_subagent_run_snapshot_to_v1(&snapshot)))
            }
            SubagentRunStoreProjection::Native => SubagentRunSnapshot::V2(Box::new(snapshot)),
        }
    }

    pub async fn initialize(&self) -> Result<(), SubagentRunStoreError> {
        match self.selection {
            SubagentRunStoreSelection::V1 => self.v1.initialize().await,
            SubagentRunStoreSelection::V2 => {
                let (Some(prepare), Some(_checkpoint)) = (&self.prepare_v2, &self.checkpoint_v1_mutation) else {
                    return Err(SubagentRunStoreError(
                        "Subagent V2 activation requires migration preparation and V1 checkpoint coordination."
                            .to_owned(),
                    ));
                };
                prepare().await?;
                self.v2.initialize().await
            }
        }
    }

    pub async fn upsert(
        &self,
        snapshot: SubagentRunSnapshot,
        manifest: Option<SubagentPrivateRunManifestV2>,
    ) -> Result<SubagentRunSnapshot, SubagentRunStoreError> {
        match self.selection {
            SubagentRunStoreSelection::V1 => {
                let v1_snap = match snapshot {
                    SubagentRunSnapshot::V1(s) => *s,
                    SubagentRunSnapshot::V2(s) => project_subagent_run_snapshot_to_v1(&s),
                };
                Ok(SubagentRunSnapshot::V1(Box::new(self.v1.upsert(v1_snap).await?)))
            }
            SubagentRunStoreSelection::V2 => {
                let v2_snap = match snapshot {
                    SubagentRunSnapshot::V2(s) => *s,
                    SubagentRunSnapshot::V1(_) => {
                        return Err(SubagentRunStoreError("V2 dispatcher requires a V2 snapshot.".to_owned()));
                    }
                };
                let man = manifest.unwrap_or_else(|| SubagentPrivateRunManifestV2::v1_import_for(&v2_snap));
                let saved = self.v2.upsert(v2_snap, man).await?;
                Ok(self.project_v2(saved))
            }
        }
    }

    pub async fn get(&self, run_id: &str) -> Result<Option<SubagentRunSnapshot>, SubagentRunStoreError> {
        match self.selection {
            SubagentRunStoreSelection::V1 => {
                Ok(self.v1.get(run_id).await?.map(|s| SubagentRunSnapshot::V1(Box::new(s))))
            }
            SubagentRunStoreSelection::V2 => Ok(self.v2.get(run_id).await?.map(|s| self.project_v2(s))),
        }
    }

    pub async fn get_with_effect_activity(
        &self,
        run_id: &str,
        chat_id: &str,
    ) -> Result<Option<(SubagentRunSnapshot, Vec<SubagentEffectActivityV1>)>, SubagentRunStoreError> {
        match self.selection {
            SubagentRunStoreSelection::V1 => Ok(self
                .v1
                .get_with_effect_activity(run_id, chat_id)
                .await?
                .map(|(s, eff)| (SubagentRunSnapshot::V1(Box::new(s)), eff))),
            SubagentRunStoreSelection::V2 => {
                Ok(self.v2.get_with_effect_activity(run_id, chat_id).await?.map(|(s, eff)| (self.project_v2(s), eff)))
            }
        }
    }

    pub async fn list_by_chat(&self, chat_id: &str) -> Result<Vec<SubagentRunSnapshot>, SubagentRunStoreError> {
        match self.selection {
            SubagentRunStoreSelection::V1 => Ok(self
                .v1
                .list_by_chat(chat_id)
                .await?
                .into_iter()
                .map(|s| SubagentRunSnapshot::V1(Box::new(s)))
                .collect()),
            SubagentRunStoreSelection::V2 => {
                Ok(self.v2.list_by_chat(chat_id).await?.into_iter().map(|s| self.project_v2(s)).collect())
            }
        }
    }

    pub async fn delete_chat(&self, chat_id: &str) -> Result<(), SubagentRunStoreError> {
        match self.selection {
            SubagentRunStoreSelection::V1 => {
                self.v1.delete_chat(chat_id).await?;
            }
            SubagentRunStoreSelection::V2 => {
                self.v2.preflight_chat_deletion(chat_id).await?;
                self.v1.delete_chat(chat_id).await?;
                self.v2.delete_chat(chat_id).await?;
                if let Some(ref checkpoint) = self.checkpoint_v1_mutation {
                    checkpoint().await?;
                }
            }
        }
        // Best-effort immediate cleanup of sidecar transcripts & fork overflows; failures leave
        // the tombstone installed so `complete_chat_deletion` / restart reconciliation retries them.
        if let Some(ref del_tx) = self.delete_chat_transcripts {
            drop(del_tx(chat_id.to_owned()).await);
        }
        if let Some(ref del_fork) = self.delete_chat_fork_overflows {
            drop(del_fork(chat_id.to_owned()).await);
        }
        Ok(())
    }

    pub async fn pending_chat_deletions(&self) -> Result<Vec<String>, SubagentRunStoreError> {
        match self.selection {
            SubagentRunStoreSelection::V1 => self.v1.pending_chat_deletions().await,
            SubagentRunStoreSelection::V2 => {
                let mut union = BTreeSet::new();
                for id in self.v1.pending_chat_deletions().await? {
                    union.insert(id);
                }
                for id in self.v2.pending_chat_deletions().await? {
                    union.insert(id);
                }
                Ok(union.into_iter().collect())
            }
        }
    }

    pub async fn complete_chat_deletion(&self, chat_id: &str) -> Result<(), SubagentRunStoreError> {
        // Sidecar transcripts & fork overflows MUST succeed before clearing the durable tombstone.
        if let Some(ref del_tx) = self.delete_chat_transcripts {
            del_tx(chat_id.to_owned()).await?;
        }
        if let Some(ref del_fork) = self.delete_chat_fork_overflows {
            del_fork(chat_id.to_owned()).await?;
        }
        match self.selection {
            SubagentRunStoreSelection::V1 => self.v1.complete_chat_deletion(chat_id).await,
            SubagentRunStoreSelection::V2 => {
                self.v2.complete_chat_deletion(chat_id).await?;
                self.v1.complete_chat_deletion(chat_id).await?;
                if let Some(ref checkpoint) = self.checkpoint_v1_mutation {
                    checkpoint().await?;
                }
                Ok(())
            }
        }
    }

    pub async fn flush(&self) -> Result<(), SubagentRunStoreError> {
        match self.selection {
            SubagentRunStoreSelection::V1 => self.v1.flush().await,
            SubagentRunStoreSelection::V2 => self.v2.flush().await,
        }
    }

    pub async fn close(&self) -> Result<(), SubagentRunStoreError> {
        match self.selection {
            SubagentRunStoreSelection::V1 => self.v1.close().await,
            SubagentRunStoreSelection::V2 => {
                drop(self.v1.close().await);
                self.v2.close().await
            }
        }
    }
}

impl PendingChatDeletionStore for SubagentRunStoreDispatcher {
    fn pending_chat_deletions_box(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<String>, SubagentRunStoreError>> + Send + '_>> {
        Box::pin(self.pending_chat_deletions())
    }
    fn complete_chat_deletion_box<'a>(
        &'a self,
        chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + 'a>> {
        Box::pin(self.complete_chat_deletion(chat_id))
    }
}

/// Selects `"v1"` or `"v2"` from environment flags (`productionSubagentRunStoreSelection`).
pub fn production_subagent_run_store_selection(env: &HashMap<String, String>) -> SubagentRunStoreSelection {
    if subagent_v2_enabled(env) { SubagentRunStoreSelection::V2 } else { SubagentRunStoreSelection::V1 }
}

/// Options for `create_production_subagent_run_store`.
pub struct ProductionSubagentRunStoreOptions {
    pub environment: HashMap<String, String>,
    pub user_data_directory: PathBuf,
    pub storage_factory: Option<StorageFactory>,
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    pub delete_chat_transcripts: Option<ChatDeleteHook>,
    pub delete_chat_fork_overflows: Option<ChatDeleteHook>,
}

/// Production-effective lifecycle selector wiring V1, V2, migration, and checkpoint coordination
/// (`createProductionSubagentRunStore`).
pub fn create_production_subagent_run_store(
    options: ProductionSubagentRunStoreOptions,
) -> Result<SubagentRunStoreDispatcher, SubagentRunStoreError> {
    if !options.user_data_directory.is_absolute() {
        return Err(SubagentRunStoreError(
            "Subagent production storage requires an absolute userData directory.".to_owned(),
        ));
    }
    let selection = production_subagent_run_store_selection(&options.environment);
    let factory: StorageFactory =
        options.storage_factory.unwrap_or_else(|| Arc::new(|dir| Arc::new(NativeSubagentRunStoreStorage::new(dir))));
    let v1_dir = options.user_data_directory.join(SUBAGENT_RUNS_V1_DIRECTORY);
    let v2_dir = options.user_data_directory.join(SUBAGENT_RUNS_V2_DIRECTORY);
    let now = options.now.unwrap_or_else(|| Arc::new(|| aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())));

    let v1 = Arc::new(SubagentRunStoreV1::new(
        v1_dir.clone(),
        SubagentRunStoreV1Options {
            storage_factory: Some(Arc::clone(&factory)),
            now: Some(Arc::clone(&now)),
            ..Default::default()
        },
    ));
    let resume_enabled = crate::feature_flag::subagent_workflow_resume_enabled(&options.environment);
    let v2 = Arc::new(SubagentRunStoreV2::new(
        v2_dir.clone(),
        SubagentRunStoreV2Options {
            storage_factory: Some(Arc::clone(&factory)),
            now: Some(Arc::clone(&now)),
            workflow_resume_enabled: Some(Arc::new(move || resume_enabled)),
            ..Default::default()
        },
    ));

    let (prepare_v2, checkpoint_v1_mutation) = if selection == SubagentRunStoreSelection::V2 {
        let prep_factory = Arc::clone(&factory);
        let prep_v1_dir = v1_dir.clone();
        let prep_v2_dir = v2_dir.clone();
        let prep_now = Arc::clone(&now);
        let prepare: AsyncHook = Arc::new(move || {
            let f = Arc::clone(&prep_factory);
            let d1 = prep_v1_dir.clone();
            let d2 = prep_v2_dir.clone();
            let clock = Arc::clone(&prep_now);
            Box::pin(async move {
                let s1 = f(d1);
                let s2 = f(d2);
                let res = migrate_subagent_run_store_v2(s1.as_ref(), s2.as_ref(), || clock()).await;
                drop(s1.close().await);
                drop(s2.close().await);
                res.map(|_| ())
            })
        });
        let cp_factory = Arc::clone(&factory);
        let cp_v1_dir = v1_dir;
        let cp_v2 = Arc::clone(&v2);
        let checkpoint: AsyncHook = Arc::new(move || {
            let f = Arc::clone(&cp_factory);
            let d1 = cp_v1_dir.clone();
            let store_v2 = Arc::clone(&cp_v2);
            Box::pin(async move {
                let s1 = f(d1);
                let cp = read_subagent_run_store_v1_checkpoint_v2(s1.as_ref()).await;
                drop(s1.close().await);
                let cp = cp?;
                store_v2.update_v1_checkpoint(cp).await
            })
        });
        (Some(prepare), Some(checkpoint))
    } else {
        (None, None)
    };

    Ok(SubagentRunStoreDispatcher::new(SubagentRunStoreDispatcherOptions {
        selection,
        projection: SubagentRunStoreProjection::Native,
        v1,
        v2: Arc::clone(&v2) as Arc<dyn SubagentRunStoreV2Backend>,
        v2_concrete: Some(v2),
        prepare_v2,
        checkpoint_v1_mutation,
        delete_chat_transcripts: options.delete_chat_transcripts,
        delete_chat_fork_overflows: options.delete_chat_fork_overflows,
    }))
}
