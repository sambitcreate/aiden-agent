//! Workflow Pre-Resume Security Gate, Process Registry, Git Drift Inspector,
//! 24h Startup Auto-Resume & WorkflowResumeHandoffs
//! (1:1 port of `main/services/subagents/workflow-resume-service.ts`).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use aiden_subagents::feature_flag::subagent_workflow_resume_enabled;
use aiden_subagents::run_store_v2::{
    ClaimWorkflowResumeInput, ClaimWorkflowResumeOutcome, SubagentRunStoreV2,
    WorkflowRunRecordV2 as StoreWorkflowRunRecordV2,
};
use async_trait::async_trait;
use regex::Regex;
use tokio::process::Command;
use tokio::sync::{Mutex as AsyncMutex, oneshot};
use uuid::Uuid;

use crate::workflow::reuse_core::{
    DEFAULT_WORKFLOW_CLAIM_TTL_MS, ERR_AUTHORITY_DENIED_ON_RESUME, ERR_CROSS_SCOPE_REUSE_FORBIDDEN,
    ERR_PRIOR_PROCESS_STILL_ALIVE, ERR_RESUME_CHAIN_LIMIT_EXCEEDED, ERR_WORKFLOW_NOT_FOUND, ERR_WORKFLOW_RESUME_BUSY,
    ERR_WORKFLOW_RESUME_DISABLED, ERR_WORKTREE_DRIFT_DETECTED, EvaluateStepReuseInput, MAX_WORKFLOW_RESUME_CHAIN_DEPTH,
    StepReuseEvaluationResult, WORKFLOW_AUTO_RESUME_SCAN_LIMIT, WorkflowActiveClaimV2, WorkflowResumeError,
    WorkflowRunRecordV2, WorkflowRunStateV2, WorkflowStepCapabilitiesV2, WorkflowStepJournalEntryV2,
    WorktreeReuseStatus, evaluate_workflow_step_reuse_eligibility, is_workflow_eligible_for_auto_resume,
    is_workflow_explicitly_resumable,
};
use crate::workflow::script_sandbox::WorkflowScriptProcessHandle;

pub const WORKFLOW_RESUME_HANDOFF_HOLD_MS: i64 = 10 * 60 * 1_000;
pub const WORKFLOW_RESUME_CLAIM_WAIT_MS: u64 = 2 * 60 * 1_000;

static RE_GIT_SHA40: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[0-9a-f]{40}$").unwrap_or_else(|_| unreachable!()));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkflowResumeMode {
    AutoResume,
    ExplicitResume,
    ReuseFrom,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum ClaimWorkflowResumeResult {
    Claimed(WorkflowRunRecordV2),
    Rejected(&'static str), // "not_found" | "busy" | "deleted"
}

#[async_trait]
pub trait WorkflowResumeStorePort: Send + Sync {
    async fn get_workflow_run(&self, workflow_id: &str) -> Option<WorkflowRunRecordV2>;
    async fn upsert_workflow_run(&self, record: WorkflowRunRecordV2) -> Result<(), String>;
    async fn list_interrupted_workflow_runs(&self, limit: usize) -> Vec<WorkflowRunRecordV2>;
    async fn claim_workflow_resume(
        &self,
        workflow_id: &str,
        chat_id: &str,
        claim_id: &str,
        owner_id: &str,
        ttl_ms: i64,
        now: i64,
    ) -> ClaimWorkflowResumeResult;
    async fn release_workflow_resume_claim(&self, workflow_id: &str, claim_id: &str) -> bool;
    /// `listWorkflowRunsByChat` (newest first). Default: none listed.
    async fn list_workflow_runs_by_chat(&self, _chat_id: &str) -> Vec<WorkflowRunRecordV2> {
        Vec::new()
    }
}

/// Production `WorkflowResumeStorePort` backed by the durable CAS `SubagentRunStoreV2`.
pub struct RunStoreV2WorkflowResumeAdapter {
    store: Arc<SubagentRunStoreV2>,
    directory: Option<PathBuf>,
    known_ids: Mutex<HashSet<String>>,
}

impl RunStoreV2WorkflowResumeAdapter {
    pub fn new(store: Arc<SubagentRunStoreV2>, directory: Option<PathBuf>) -> Self {
        Self { store, directory, known_ids: Mutex::new(HashSet::new()) }
    }

    pub fn store(&self) -> &Arc<SubagentRunStoreV2> {
        &self.store
    }

    fn to_store_record(record: &WorkflowRunRecordV2) -> Result<StoreWorkflowRunRecordV2, String> {
        let value = serde_json::to_value(record).map_err(|e| format!("Failed to serialize workflow record: {e}"))?;
        serde_json::from_value(value).map_err(|e| format!("Failed to convert workflow record for run store: {e}"))
    }

    fn from_store_record(record: StoreWorkflowRunRecordV2) -> Option<WorkflowRunRecordV2> {
        let value = serde_json::to_value(record).ok()?;
        serde_json::from_value(value).ok()
    }

    fn discover_persisted_ids(&self) -> Vec<String> {
        let mut ids: HashSet<String> =
            self.known_ids.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter().cloned().collect();
        if let Some(ref dir) = self.directory {
            let db_path = dir.join("subagent-runs-v2.json");
            if let Ok(raw) = std::fs::read_to_string(db_path)
                && let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw)
                && let Some(workflows) = parsed.get("workflows").and_then(serde_json::Value::as_array)
            {
                for entry in workflows {
                    if let Some(id) = entry.get("workflowId").and_then(serde_json::Value::as_str) {
                        ids.insert(id.to_owned());
                    }
                }
            }
        }
        ids.into_iter().collect()
    }
}

#[async_trait]
impl WorkflowResumeStorePort for RunStoreV2WorkflowResumeAdapter {
    async fn get_workflow_run(&self, workflow_id: &str) -> Option<WorkflowRunRecordV2> {
        self.store.get_workflow_run(workflow_id).await.ok().flatten().and_then(Self::from_store_record)
    }

    async fn upsert_workflow_run(&self, record: WorkflowRunRecordV2) -> Result<(), String> {
        let workflow_id = record.workflow_id.clone();
        let store_rec = Self::to_store_record(&record)?;
        self.store.upsert_workflow_run(store_rec).await.map_err(|e| e.to_string())?;
        self.known_ids.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(workflow_id);
        Ok(())
    }

    async fn list_workflow_runs_by_chat(&self, chat_id: &str) -> Vec<WorkflowRunRecordV2> {
        self.store
            .list_workflow_runs_by_chat(chat_id)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter_map(Self::from_store_record)
            .collect()
    }

    async fn list_interrupted_workflow_runs(&self, limit: usize) -> Vec<WorkflowRunRecordV2> {
        let ids = self.discover_persisted_ids();
        let mut list = Vec::new();
        for id in ids {
            if let Some(rec) = self.get_workflow_run(&id).await
                && rec.state == WorkflowRunStateV2::Interrupted
            {
                list.push(rec);
            }
        }
        list.sort_by_key(|w| std::cmp::Reverse(w.updated_at));
        list.truncate(limit);
        list
    }

    async fn claim_workflow_resume(
        &self,
        workflow_id: &str,
        chat_id: &str,
        claim_id: &str,
        owner_id: &str,
        ttl_ms: i64,
        _now: i64,
    ) -> ClaimWorkflowResumeResult {
        match self
            .store
            .claim_workflow_resume(ClaimWorkflowResumeInput {
                workflow_id: workflow_id.to_owned(),
                chat_id: chat_id.to_owned(),
                claim_id: claim_id.to_owned(),
                owner_id: owner_id.to_owned(),
                ttl_ms: Some(ttl_ms),
            })
            .await
        {
            Ok(ClaimWorkflowResumeOutcome::Claimed(rec)) => match Self::from_store_record(rec) {
                Some(converted) => ClaimWorkflowResumeResult::Claimed(converted),
                None => ClaimWorkflowResumeResult::Rejected("not_found"),
            },
            Ok(ClaimWorkflowResumeOutcome::Busy) => ClaimWorkflowResumeResult::Rejected("busy"),
            Ok(ClaimWorkflowResumeOutcome::Deleted) => ClaimWorkflowResumeResult::Rejected("deleted"),
            Ok(ClaimWorkflowResumeOutcome::NotFound) | Err(_) => ClaimWorkflowResumeResult::Rejected("not_found"),
        }
    }

    async fn release_workflow_resume_claim(&self, workflow_id: &str, claim_id: &str) -> bool {
        self.store.release_workflow_resume_claim(workflow_id, claim_id).await.unwrap_or(false)
    }
}

/// In-memory durable-compatible store port implementing atomic claim CAS, preservation of active claims, and chat purge.
#[derive(Default)]
pub struct InMemoryWorkflowResumeStore {
    records: Mutex<HashMap<String, WorkflowRunRecordV2>>,
}

impl InMemoryWorkflowResumeStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn delete_chat(&self, chat_id: &str) {
        self.records.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|_, v| v.chat_id != chat_id);
    }

    pub fn list_by_chat(&self, chat_id: &str) -> Vec<WorkflowRunRecordV2> {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter(|v| v.chat_id == chat_id)
            .cloned()
            .collect()
    }
}

#[async_trait]
impl WorkflowResumeStorePort for InMemoryWorkflowResumeStore {
    async fn get_workflow_run(&self, workflow_id: &str) -> Option<WorkflowRunRecordV2> {
        self.records.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(workflow_id).cloned()
    }

    async fn upsert_workflow_run(&self, mut record: WorkflowRunRecordV2) -> Result<(), String> {
        let mut guard = self.records.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = guard.get(&record.workflow_id)
            && let Some(ref existing_claim) = existing.active_claim
        {
            match &record.active_claim {
                None => {
                    // Preserve active resume claim against unrelated upserts (#268-5c).
                    record.active_claim = Some(existing_claim.clone());
                }
                Some(incoming) if incoming.claim_id != existing_claim.claim_id => {
                    return Err("upsertWorkflowRun cannot overwrite an active resume claim.".to_owned());
                }
                Some(_) => {}
            }
        }
        guard.insert(record.workflow_id.clone(), record);
        Ok(())
    }

    async fn list_workflow_runs_by_chat(&self, chat_id: &str) -> Vec<WorkflowRunRecordV2> {
        let mut list: Vec<WorkflowRunRecordV2> = self
            .records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter(|w| w.chat_id == chat_id)
            .cloned()
            .collect();
        list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.workflow_id.cmp(&b.workflow_id)));
        list
    }

    async fn list_interrupted_workflow_runs(&self, limit: usize) -> Vec<WorkflowRunRecordV2> {
        let mut list: Vec<WorkflowRunRecordV2> = self
            .records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter(|w| w.state == WorkflowRunStateV2::Interrupted)
            .cloned()
            .collect();
        list.sort_by_key(|w| std::cmp::Reverse(w.updated_at));
        list.truncate(limit);
        list
    }

    async fn claim_workflow_resume(
        &self,
        workflow_id: &str,
        chat_id: &str,
        claim_id: &str,
        owner_id: &str,
        ttl_ms: i64,
        now: i64,
    ) -> ClaimWorkflowResumeResult {
        let mut guard = self.records.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(rec) = guard.get_mut(workflow_id) else {
            return ClaimWorkflowResumeResult::Rejected("not_found");
        };
        if rec.chat_id != chat_id {
            return ClaimWorkflowResumeResult::Rejected("not_found");
        }
        if let Some(ref existing) = rec.active_claim
            && existing.expires_at > now
        {
            return ClaimWorkflowResumeResult::Rejected("busy");
        }
        rec.active_claim = Some(WorkflowActiveClaimV2 {
            claim_id: claim_id.to_owned(),
            owner_id: owner_id.to_owned(),
            claimed_at: now,
            expires_at: now + ttl_ms.max(1),
        });
        ClaimWorkflowResumeResult::Claimed(rec.clone())
    }

    async fn release_workflow_resume_claim(&self, workflow_id: &str, claim_id: &str) -> bool {
        let mut guard = self.records.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(rec) = guard.get_mut(workflow_id) else {
            return false;
        };
        if rec.active_claim.as_ref().is_some_and(|c| c.claim_id == claim_id) {
            rec.active_claim = None;
            return true;
        }
        false
    }
}

#[async_trait]
pub trait ProcessExitProbe: Send + Sync {
    async fn has_exited(&self) -> bool;
}

type InferenceProbeMap = HashMap<String, Vec<(u64, Arc<dyn ProcessExitProbe>)>>;
type ScriptHandleMap = HashMap<String, Vec<(u64, Arc<dyn WorkflowScriptProcessHandle>)>>;

/// Process registry for observed OS exit proof prior to resume (`createWorkflowProcessRegistry`).
#[derive(Default)]
pub struct WorkflowProcessRegistry {
    next_id: AtomicU64,
    inference: Mutex<InferenceProbeMap>,
    scripts: Mutex<ScriptHandleMap>,
}

impl WorkflowProcessRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_inference_process(&self, workflow_id: &str, probe: Arc<dyn ProcessExitProbe>) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        self.inference
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(workflow_id.to_owned())
            .or_default()
            .push((id, probe));
        id
    }

    pub fn unregister_inference_process(&self, workflow_id: &str, id: u64) {
        let mut guard = self.inference.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(v) = guard.get_mut(workflow_id) {
            v.retain(|(i, _)| *i != id);
            if v.is_empty() {
                guard.remove(workflow_id);
            }
        }
    }

    pub fn register_script_process(&self, workflow_id: &str, proc: Arc<dyn WorkflowScriptProcessHandle>) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        self.scripts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(workflow_id.to_owned())
            .or_default()
            .push((id, proc));
        id
    }

    pub fn unregister_script_process(&self, workflow_id: &str, id: u64) {
        let mut guard = self.scripts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(v) = guard.get_mut(workflow_id) {
            v.retain(|(i, _)| *i != id);
            if v.is_empty() {
                guard.remove(workflow_id);
            }
        }
    }

    pub fn script_process_count(&self, workflow_id: &str) -> usize {
        self.scripts.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(workflow_id).map_or(0, Vec::len)
    }

    pub async fn verify_all_exited(&self, workflow_id: &str) -> Result<(), WorkflowResumeError> {
        let infs: Vec<Arc<dyn ProcessExitProbe>> = self
            .inference
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(workflow_id)
            .map(|v| v.iter().map(|(_, p)| Arc::clone(p)).collect())
            .unwrap_or_default();
        for p in infs {
            if !p.has_exited().await {
                return Err(WorkflowResumeError::new(
                    ERR_PRIOR_PROCESS_STILL_ALIVE,
                    "Cannot resume workflow while a prior subagent inference process has not exited.",
                ));
            }
        }
        let scrs: Vec<Arc<dyn WorkflowScriptProcessHandle>> = self
            .scripts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(workflow_id)
            .map(|v| v.iter().map(|(_, p)| Arc::clone(p)).collect())
            .unwrap_or_default();
        for p in scrs {
            if !p.has_exited().await {
                return Err(WorkflowResumeError::new(
                    ERR_PRIOR_PROCESS_STILL_ALIVE,
                    "Cannot resume workflow while a prior workflow script host process has not exited.",
                ));
            }
        }
        Ok(())
    }
}

/// Fail-soft live `git rev-parse HEAD` helper (`readGitHeadSha`).
pub async fn read_git_head_sha(folder_path: &Path) -> Option<String> {
    let mut git = Command::new("git");
    git.arg("-C")
        .arg(folder_path)
        .args(["rev-parse", "--verify", "HEAD"])
        .env_clear()
        .env("PATH", "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin")
        .env("LANG", "C")
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(3), aiden_core::spawn_lock::with_spawn_lock(|| git.output()))
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if RE_GIT_SHA40.is_match(&s) { Some(s.to_ascii_lowercase()) } else { None }
}

/// Fail-closed worktree cleanliness & HEAD SHA inspector (`inspectGitWorktreeAtPath`).
pub async fn inspect_git_worktree_at_path(worktree_path: &Path) -> WorktreeReuseStatus {
    let mut git = Command::new("git");
    git.arg("-C")
        .arg(worktree_path)
        .args(["status", "--porcelain", "--untracked-files=normal"])
        .env_clear()
        .env("PATH", "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin")
        .env("LANG", "C")
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let status_out =
        tokio::time::timeout(Duration::from_secs(5), aiden_core::spawn_lock::with_spawn_lock(|| git.output())).await;
    let head = read_git_head_sha(worktree_path).await;
    match status_out {
        Ok(Ok(out)) if out.status.success() => {
            let clean = String::from_utf8_lossy(&out.stdout).trim().is_empty() && head.is_some();
            WorktreeReuseStatus { clean, current_head_sha: head }
        }
        _ => WorktreeReuseStatus { clean: false, current_head_sha: None },
    }
}

#[derive(Debug, Clone)]
pub enum WorkflowResumeLiveAuthorityVerdict {
    Denied {
        reason: String,
    },
    Allowed {
        permitted_capabilities: WorkflowStepCapabilitiesV2,
        requires_ask_approval_for_remaining_steps: bool,
        pending_approval_reason: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct WorkflowExpectedStepFingerprint {
    pub lane_id: String,
    pub step_key: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowReusedStepMilestone {
    pub kind: &'static str,
    pub workflow_id: String,
    pub lane_id: String,
    pub step_key: String,
    pub fingerprint: String,
}

pub type ResolveLiveAuthorityFn = Arc<
    dyn Fn(
            WorkflowRunRecordV2,
            String,
            String,
            WorkflowResumeMode,
        ) -> Pin<Box<dyn Future<Output = Result<WorkflowResumeLiveAuthorityVerdict, String>> + Send>>
        + Send
        + Sync,
>;

pub type InspectWorktreeFn = Arc<
    dyn Fn(
            WorkflowStepJournalEntryV2,
            WorkflowRunRecordV2,
        ) -> Pin<Box<dyn Future<Output = Result<WorktreeReuseStatus, String>> + Send>>
        + Send
        + Sync,
>;

pub struct PrepareWorkflowResumeInput {
    pub store: Arc<dyn WorkflowResumeStorePort>,
    pub workflow_id: String,
    pub target_chat_id: String,
    pub target_workspace_id: String,
    pub mode: WorkflowResumeMode,
    pub owner_id: String,
    pub env: HashMap<String, String>,
    pub now: i64,
    pub claim_ttl_ms: Option<i64>,
    pub process_registry: Option<Arc<WorkflowProcessRegistry>>,
    pub resolve_live_authority: ResolveLiveAuthorityFn,
    pub expected_steps: Option<Vec<WorkflowExpectedStepFingerprint>>,
    pub expected_base_git_head_sha: Option<String>,
    pub inspect_worktree: Option<InspectWorktreeFn>,
}

#[derive(Clone)]
pub struct PreparedWorkflowResumeV2 {
    pub status: &'static str, // "ready" | "needs_attention"
    pub mode: WorkflowResumeMode,
    pub workflow: WorkflowRunRecordV2,
    pub claim_id: String,
    pub next_resume_chain_depth: u32,
    pub reused_steps: HashMap<String, WorkflowStepJournalEntryV2>,
    pub reused_milestones: Vec<WorkflowReusedStepMilestone>,
    pub permitted_capabilities: WorkflowStepCapabilitiesV2,
    pub pending_approval_reason: Option<String>,
    store: Arc<dyn WorkflowResumeStorePort>,
    released: Arc<std::sync::atomic::AtomicBool>,
}

impl PreparedWorkflowResumeV2 {
    pub async fn release_claim(&self) -> bool {
        if self.released.swap(true, Ordering::SeqCst) {
            return false;
        }
        self.store.release_workflow_resume_claim(&self.workflow.workflow_id, &self.claim_id).await
    }
}

/// Non-negotiable 5-step pre-resume security gate (`prepareWorkflowResumeV2`).
pub async fn prepare_workflow_resume_v2(
    input: PrepareWorkflowResumeInput,
) -> Result<PreparedWorkflowResumeV2, WorkflowResumeError> {
    if !subagent_workflow_resume_enabled(&input.env) {
        return Err(WorkflowResumeError::new(
            ERR_WORKFLOW_RESUME_DISABLED,
            "Workflow resume and step reuse are disabled by AIDEN_SUBAGENT_WORKFLOW_RESUME_ENABLED=0.",
        ));
    }
    let source = input.store.get_workflow_run(&input.workflow_id).await.ok_or_else(|| {
        WorkflowResumeError::new(ERR_WORKFLOW_NOT_FOUND, format!("Workflow \"{}\" was not found.", input.workflow_id))
    })?;

    // Gate 0a: Strict cross-chat & cross-workspace isolation (never leak foreign resource names #274-1).
    if source.chat_id != input.target_chat_id || source.workspace_id != input.target_workspace_id {
        return Err(WorkflowResumeError::new(
            ERR_CROSS_SCOPE_REUSE_FORBIDDEN,
            "Workflow resume and step reuse are forbidden across different chats or workspaces.",
        ));
    }

    // Gate 0b: Never trust persisted authority.
    if source.descriptor.reusable_authority {
        return Err(WorkflowResumeError::new(
            ERR_AUTHORITY_DENIED_ON_RESUME,
            "Persisted workflow descriptor violated reusableAuthority=false invariant.",
        ));
    }

    // Gate 0c: Resume chain depth ceiling.
    if source.resume_chain_depth >= MAX_WORKFLOW_RESUME_CHAIN_DEPTH {
        return Err(WorkflowResumeError::new(
            ERR_RESUME_CHAIN_LIMIT_EXCEEDED,
            format!(
                "Workflow \"{}\" reached the maximum resume chain depth ({MAX_WORKFLOW_RESUME_CHAIN_DEPTH}).",
                source.workflow_id
            ),
        ));
    }

    // Gate 0d: Lifecycle eligibility.
    match input.mode {
        WorkflowResumeMode::AutoResume => {
            if !is_workflow_eligible_for_auto_resume(&source, input.now) {
                return Err(WorkflowResumeError::new(
                    ERR_WORKFLOW_NOT_FOUND,
                    format!("Workflow \"{}\" is not eligible for 24h auto-resume.", source.workflow_id),
                ));
            }
        }
        WorkflowResumeMode::ExplicitResume => {
            if !is_workflow_explicitly_resumable(&source) {
                return Err(WorkflowResumeError::new(
                    ERR_WORKFLOW_RESUME_BUSY,
                    format!("Workflow \"{}\" in state {:?} cannot be resumed.", source.workflow_id, source.state),
                ));
            }
        }
        WorkflowResumeMode::ReuseFrom => {
            if source.state == WorkflowRunStateV2::Running {
                return Err(WorkflowResumeError::new(
                    ERR_WORKFLOW_RESUME_BUSY,
                    format!("Workflow \"{}\" is still running and cannot be reused.", source.workflow_id),
                ));
            }
        }
    }

    // Gate 1: Observed OS process-terminal proof.
    if let Some(ref reg) = input.process_registry {
        reg.verify_all_exited(&source.workflow_id).await?;
    }

    // Gate 2: Exclusive atomic store claim.
    let claim_id = format!("wfclaim_{}", Uuid::new_v4().simple());
    let claimed_wf = match input
        .store
        .claim_workflow_resume(
            &source.workflow_id,
            &input.target_chat_id,
            &claim_id,
            &input.owner_id,
            input.claim_ttl_ms.unwrap_or(DEFAULT_WORKFLOW_CLAIM_TTL_MS),
            input.now,
        )
        .await
    {
        ClaimWorkflowResumeResult::Claimed(w) => w,
        ClaimWorkflowResumeResult::Rejected("busy") => {
            return Err(WorkflowResumeError::new(
                ERR_WORKFLOW_RESUME_BUSY,
                format!("Workflow \"{}\" already has an active resume claim.", source.workflow_id),
            ));
        }
        ClaimWorkflowResumeResult::Rejected(_) => {
            return Err(WorkflowResumeError::new(
                ERR_WORKFLOW_NOT_FOUND,
                format!("Workflow \"{}\" is no longer available to resume.", source.workflow_id),
            ));
        }
    };

    // From here on, release claim on any error.
    let eval_res: Result<PreparedWorkflowResumeV2, WorkflowResumeError> = async {
        // Gate 3: Fresh live authority resolution.
        let verdict = (input.resolve_live_authority)(
            claimed_wf.clone(),
            input.target_chat_id.clone(),
            input.target_workspace_id.clone(),
            input.mode,
        )
        .await
        .map_err(|e| WorkflowResumeError::new(ERR_AUTHORITY_DENIED_ON_RESUME, e))?;

        let (permitted_caps, requires_ask, pending_reason) = match verdict {
            WorkflowResumeLiveAuthorityVerdict::Denied { reason } => {
                return Err(WorkflowResumeError::new(ERR_AUTHORITY_DENIED_ON_RESUME, reason));
            }
            WorkflowResumeLiveAuthorityVerdict::Allowed {
                permitted_capabilities,
                requires_ask_approval_for_remaining_steps,
                pending_approval_reason,
            } => (permitted_capabilities, requires_ask_approval_for_remaining_steps, pending_approval_reason),
        };

        // Gate 4: Strict content-addressed step cache-hit evaluation & worktree drift check.
        let mut reused_steps = HashMap::new();
        let mut reused_milestones = Vec::new();

        let candidates: Vec<WorkflowExpectedStepFingerprint> = match &input.expected_steps {
            Some(list) => list.clone(),
            None => claimed_wf
                .steps
                .iter()
                .map(|s| WorkflowExpectedStepFingerprint {
                    lane_id: s.lane_id.clone(),
                    step_key: s.step_key.clone(),
                    fingerprint: s.fingerprint.clone(),
                })
                .collect(),
        };

        for cand in &candidates {
            let prior = claimed_wf.steps.iter().find(|s| s.lane_id == cand.lane_id && s.step_key == cand.step_key);

            if input.expected_steps.is_none()
                && let (Some(expected_sha), Some(prior_sha)) =
                    (input.expected_base_git_head_sha.as_deref(), prior.and_then(|p| p.base_git_head_sha.as_deref()))
                && prior_sha != expected_sha
            {
                continue;
            }

            let mut wt_status: Option<WorktreeReuseStatus> = None;
            if let Some(p) = prior
                && p.worktree_head_sha.is_some()
            {
                let Some(ref inspector) = input.inspect_worktree else {
                    return Err(WorkflowResumeError::new(
                        ERR_WORKTREE_DRIFT_DETECTED,
                        format!(
                            "Step {}/{} requires worktree verification, but no inspector provided.",
                            cand.lane_id, cand.step_key
                        ),
                    ));
                };
                wt_status = Some(
                    inspector(p.clone(), claimed_wf.clone())
                        .await
                        .unwrap_or(WorktreeReuseStatus { clean: false, current_head_sha: None }),
                );
            }

            match evaluate_workflow_step_reuse_eligibility(&EvaluateStepReuseInput {
                source_workflow: &claimed_wf,
                target_chat_id: &input.target_chat_id,
                target_workspace_id: &input.target_workspace_id,
                lane_id: &cand.lane_id,
                step_key: &cand.step_key,
                expected_fingerprint: &cand.fingerprint,
                live_capabilities: permitted_caps,
                worktree_status: wt_status.as_ref(),
            }) {
                StepReuseEvaluationResult::Reusable { entry } => {
                    let key = format!("{}::{}", cand.lane_id, cand.step_key);
                    reused_milestones.push(WorkflowReusedStepMilestone {
                        kind: "stage_reused",
                        workflow_id: claimed_wf.workflow_id.clone(),
                        lane_id: cand.lane_id.clone(),
                        step_key: cand.step_key.clone(),
                        fingerprint: entry.fingerprint.clone(),
                    });
                    reused_steps.insert(key, entry);
                }
                StepReuseEvaluationResult::NotReusable { error_code, detail, .. } => {
                    if error_code == Some(ERR_CROSS_SCOPE_REUSE_FORBIDDEN) {
                        return Err(WorkflowResumeError::new(ERR_CROSS_SCOPE_REUSE_FORBIDDEN, detail));
                    }
                    if error_code == Some(ERR_WORKTREE_DRIFT_DETECTED) {
                        return Err(WorkflowResumeError::new(ERR_WORKTREE_DRIFT_DETECTED, detail));
                    }
                }
            }
        }

        // Gate 5: Visible needs_attention pause if remaining steps need Ask approval.
        let status = if requires_ask { "needs_attention" } else { "ready" };
        let pending_approval_reason =
            if requires_ask {
                Some(pending_reason.unwrap_or_else(|| {
                    "Remaining workflow steps require fresh human approval before resuming.".to_owned()
                }))
            } else {
                None
            };

        Ok(PreparedWorkflowResumeV2 {
            status,
            mode: input.mode,
            next_resume_chain_depth: claimed_wf.resume_chain_depth + 1,
            workflow: claimed_wf,
            claim_id: claim_id.clone(),
            reused_steps,
            reused_milestones,
            permitted_capabilities: permitted_caps,
            pending_approval_reason,
            store: Arc::clone(&input.store),
            released: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        })
    }
    .await;

    match eval_res {
        Ok(p) => Ok(p),
        Err(e) => {
            input.store.release_workflow_resume_claim(&source.workflow_id, &claim_id).await;
            Err(e)
        }
    }
}

fn is_env_truthy(val: Option<&String>) -> bool {
    let Some(s) = val else {
        return false;
    };
    let n = s.trim().to_ascii_lowercase();
    !n.is_empty() && n != "0" && n != "false"
}

/// True ONLY on an interactive attended desktop reopen (`isInteractiveAttendedDesktopLaunch`).
pub fn is_interactive_attended_desktop_launch(
    env: &HashMap<String, String>,
    is_headless: bool,
    allow_auto_resume_in_tests: bool,
) -> bool {
    if is_headless {
        return false;
    }
    if allow_auto_resume_in_tests {
        return true;
    }
    if env.get("NODE_ENV").map(String::as_str) == Some("test") {
        return false;
    }
    if is_env_truthy(env.get("CI"))
        || is_env_truthy(env.get("AIDEN_E2E"))
        || is_env_truthy(env.get("AIDEN_SMOKE"))
        || is_env_truthy(env.get("AIDEN_PACKAGED_SOAK"))
        || is_env_truthy(env.get("AIDEN_HEADLESS"))
    {
        return false;
    }
    true
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupWorkflowAutoResumeRejected {
    pub workflow_id: String,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupWorkflowAutoResumeResult {
    pub skipped_reason: Option<&'static str>,
    pub scanned: usize,
    pub resumed_workflow_ids: Vec<String>,
    pub paused_needs_attention_workflow_ids: Vec<String>,
    pub rejected: Vec<StartupWorkflowAutoResumeRejected>,
}

pub type ExecuteResumedWorkflowFn = Arc<
    dyn Fn(PreparedWorkflowResumeV2) -> Pin<Box<dyn Future<Output = Result<(), WorkflowResumeError>> + Send>>
        + Send
        + Sync,
>;
pub type OnNeedsAttentionFn =
    Arc<dyn Fn(PreparedWorkflowResumeV2) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

pub struct StartupWorkflowAutoResumeOptions {
    pub store: Arc<dyn WorkflowResumeStorePort>,
    pub auto_resume_on_reopen: bool,
    pub is_headless: bool,
    pub allow_auto_resume_in_tests: bool,
    pub owner_id: String,
    pub env: HashMap<String, String>,
    pub now: i64,
    pub scan_limit: Option<usize>,
    pub process_registry: Option<Arc<WorkflowProcessRegistry>>,
    pub resolve_live_authority: ResolveLiveAuthorityFn,
    pub inspect_worktree: Option<InspectWorktreeFn>,
    pub execute_resumed_workflow: ExecuteResumedWorkflowFn,
    pub on_needs_attention: Option<OnNeedsAttentionFn>,
}

/// 24h Auto-Resume on Interactive Attended Reopen (`runStartupWorkflowAutoResume`).
pub async fn run_startup_workflow_auto_resume(
    options: StartupWorkflowAutoResumeOptions,
) -> StartupWorkflowAutoResumeResult {
    if !subagent_workflow_resume_enabled(&options.env) {
        return StartupWorkflowAutoResumeResult {
            skipped_reason: Some("feature_disabled"),
            scanned: 0,
            resumed_workflow_ids: Vec::new(),
            paused_needs_attention_workflow_ids: Vec::new(),
            rejected: Vec::new(),
        };
    }
    if !options.auto_resume_on_reopen {
        return StartupWorkflowAutoResumeResult {
            skipped_reason: Some("setting_disabled"),
            scanned: 0,
            resumed_workflow_ids: Vec::new(),
            paused_needs_attention_workflow_ids: Vec::new(),
            rejected: Vec::new(),
        };
    }
    if !is_interactive_attended_desktop_launch(&options.env, options.is_headless, options.allow_auto_resume_in_tests) {
        return StartupWorkflowAutoResumeResult {
            skipped_reason: Some("non_interactive_launch"),
            scanned: 0,
            resumed_workflow_ids: Vec::new(),
            paused_needs_attention_workflow_ids: Vec::new(),
            rejected: Vec::new(),
        };
    }

    let limit = options.scan_limit.unwrap_or(WORKFLOW_AUTO_RESUME_SCAN_LIMIT).clamp(1, WORKFLOW_AUTO_RESUME_SCAN_LIMIT);
    let candidates = options.store.list_interrupted_workflow_runs(limit).await;
    let scanned = candidates.len();
    let mut resumed = Vec::new();
    let mut paused = Vec::new();
    let mut rejected = Vec::new();

    for wf in candidates {
        if !is_workflow_eligible_for_auto_resume(&wf, options.now) {
            continue;
        }
        let prep_res = prepare_workflow_resume_v2(PrepareWorkflowResumeInput {
            store: Arc::clone(&options.store),
            workflow_id: wf.workflow_id.clone(),
            target_chat_id: wf.chat_id.clone(),
            target_workspace_id: wf.workspace_id.clone(),
            mode: WorkflowResumeMode::AutoResume,
            owner_id: options.owner_id.clone(),
            env: options.env.clone(),
            now: options.now,
            claim_ttl_ms: None,
            process_registry: options.process_registry.clone(),
            resolve_live_authority: Arc::clone(&options.resolve_live_authority),
            expected_steps: None,
            expected_base_git_head_sha: None,
            inspect_worktree: options.inspect_worktree.clone(),
        })
        .await;

        match prep_res {
            Err(e) => {
                rejected.push(StartupWorkflowAutoResumeRejected {
                    workflow_id: wf.workflow_id,
                    code: e.code.to_owned(),
                    message: e.message,
                });
            }
            Ok(prepared) => {
                if prepared.status == "needs_attention" {
                    if let Some(ref cb) = options.on_needs_attention {
                        cb(prepared.clone()).await;
                    }
                    paused.push(wf.workflow_id);
                } else {
                    match (options.execute_resumed_workflow)(prepared.clone()).await {
                        Ok(()) => resumed.push(wf.workflow_id),
                        Err(e) => rejected.push(StartupWorkflowAutoResumeRejected {
                            workflow_id: wf.workflow_id,
                            code: e.code.to_owned(),
                            message: e.message,
                        }),
                    }
                }
                prepared.release_claim().await;
            }
        }
    }

    StartupWorkflowAutoResumeResult {
        skipped_reason: None,
        scanned,
        resumed_workflow_ids: resumed,
        paused_needs_attention_workflow_ids: paused,
        rejected,
    }
}

pub struct WorkflowResumeDelivery {
    pub turn_ended: Pin<Box<dyn Future<Output = ()> + Send>>,
}

pub type DeliverWorkflowResumeFn = Arc<
    dyn Fn(
            PreparedWorkflowResumeV2,
            WorkflowResumeMode,
        ) -> Pin<Box<dyn Future<Output = Option<WorkflowResumeDelivery>> + Send>>
        + Send
        + Sync,
>;

/// Hands a prepared resume to the chat turn that runs it (`WorkflowResumeHandoffs`).
pub struct WorkflowResumeHandoffs {
    store: Arc<dyn WorkflowResumeStorePort>,
    deliver: DeliverWorkflowResumeFn,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    claim_wait_ms: u64,
    state: Arc<AsyncMutex<HandoffState>>,
}

#[derive(Default)]
struct HandoffState {
    next_id: u64,
    in_flight: HashSet<String>,
    handed_off_at: HashMap<String, i64>,
    pending_claims: HashMap<String, (u64, oneshot::Sender<()>)>,
}

impl WorkflowResumeHandoffs {
    pub fn new(
        store: Arc<dyn WorkflowResumeStorePort>,
        deliver: DeliverWorkflowResumeFn,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
        claim_wait_ms: Option<u64>,
    ) -> Self {
        Self {
            store,
            deliver,
            now,
            claim_wait_ms: claim_wait_ms.unwrap_or(WORKFLOW_RESUME_CLAIM_WAIT_MS),
            state: Arc::new(AsyncMutex::new(HandoffState::default())),
        }
    }

    pub async fn claimed(&self, workflow_id: &str) {
        let tx = self.state.lock().await.pending_claims.remove(workflow_id).map(|(_, tx)| tx);
        if let Some(sender) = tx {
            sender.send(()).ok();
        }
    }

    pub async fn hand_off(
        &self,
        prepared: PreparedWorkflowResumeV2,
        trigger: WorkflowResumeMode,
    ) -> Result<(), WorkflowResumeError> {
        let workflow_id = prepared.workflow.workflow_id.clone();
        let now = (self.now)();
        let (handoff_id, claim_rx) = {
            let mut st = self.state.lock().await;
            st.handed_off_at.retain(|_, &mut at| now - at < WORKFLOW_RESUME_HANDOFF_HOLD_MS);
            if st.in_flight.contains(&workflow_id) || st.handed_off_at.contains_key(&workflow_id) {
                drop(st);
                prepared.release_claim().await;
                return Err(WorkflowResumeError::new(
                    ERR_WORKFLOW_RESUME_BUSY,
                    format!("Workflow \"{workflow_id}\" was already handed to its chat to resume."),
                ));
            }
            st.next_id += 1;
            let hid = st.next_id;
            st.in_flight.insert(workflow_id.clone());
            let (tx, rx) = oneshot::channel();
            st.pending_claims.insert(workflow_id.clone(), (hid, tx));
            (hid, rx)
        };

        prepared.release_claim().await;
        let delivery = (self.deliver)(prepared.clone(), trigger).await;
        let Some(delivery) = delivery else {
            let mut st = self.state.lock().await;
            st.in_flight.remove(&workflow_id);
            if st.pending_claims.get(&workflow_id).is_some_and(|(id, _)| *id == handoff_id) {
                st.pending_claims.remove(&workflow_id);
            }
            return Err(WorkflowResumeError::new(
                ERR_WORKFLOW_RESUME_BUSY,
                format!(
                    "Workflow \"{workflow_id}\" did not start resuming: no turn that can resume it could take it now. Try again once the chat is idle."
                ),
            ));
        };

        let held_at = (self.now)();
        self.state.lock().await.handed_off_at.insert(workflow_id.clone(), held_at);

        let state_bg = Arc::clone(&self.state);
        let store_bg = Arc::clone(&self.store);
        let wf_id_bg = workflow_id.clone();
        let (done_tx, done_rx) = oneshot::channel::<&'static str>();

        tokio::spawn(async move {
            // TS `Promise.race([claim, ended])`: a claim taken before the turn's end always wins,
            // even when both are ready by the time this task polls.
            let outcome = tokio::select! {
                biased;
                res = claim_rx => if res.is_ok() { "claimed" } else { "ended" },
                () = delivery.turn_ended => "ended",
            };
            {
                let mut st = state_bg.lock().await;
                if st.pending_claims.get(&wf_id_bg).is_some_and(|(id, _)| *id == handoff_id) {
                    st.pending_claims.remove(&wf_id_bg);
                }
                if outcome == "ended" && st.handed_off_at.get(&wf_id_bg).copied() == Some(held_at) {
                    st.handed_off_at.remove(&wf_id_bg);
                }
            }
            if outcome == "claimed"
                && trigger == WorkflowResumeMode::AutoResume
                && let Some(mut cur) = store_bg.get_workflow_run(&wf_id_bg).await
                && cur.auto_resume_eligible
            {
                cur.active_claim = None;
                cur.auto_resume_eligible = false;
                store_bg.upsert_workflow_run(cur).await.ok();
            }
            done_tx.send(outcome).ok();
        });

        let wait_res = tokio::time::timeout(Duration::from_millis(self.claim_wait_ms), done_rx).await;
        self.state.lock().await.in_flight.remove(&workflow_id);

        match wait_res {
            Ok(Ok("claimed")) => Ok(()),
            Ok(Ok(_)) => Err(WorkflowResumeError::new(
                ERR_WORKFLOW_RESUME_BUSY,
                format!(
                    "Workflow \"{workflow_id}\" did not start resuming: its turn ended without resuming it. Try again."
                ),
            )),
            _ => Err(WorkflowResumeError::new(
                ERR_WORKFLOW_RESUME_BUSY,
                format!("Workflow \"{workflow_id}\" did not start resuming: its turn has not resumed it yet."),
            )),
        }
    }
}

/// `AgentNoticePost` (`follow-through/notice-delivery.ts`): one notice posted into a chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentNoticePost {
    pub chat_id: String,
    pub notice: aiden_shared::follow_through::AgentNoticeV1,
    /// Model-facing text.
    pub text: String,
    /// Start a follow-up turn when the chat is idle. False only records the card.
    pub wake: bool,
}

/// `QueueIntoRunResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueIntoRunResult {
    /// Nothing is running in the chat that takes input.
    NoRun,
    /// A run that cannot take the input holds the chat; `holder` names it.
    Busy {
        holder: Option<String>,
    },
    /// `stream_id` names the run that took it, when the caller tracks that run.
    Queued {
        message_id: String,
        stream_id: Option<String>,
    },
    /// The run ended after the message was saved: it is in the transcript, unread.
    Saved {
        message_id: String,
    },
    Rejected,
}

/// `StartTurnResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartTurnResult {
    Started {
        stream_id: String,
        message_id: Option<String>,
    },
    /// Another turn holds the chat right now.
    Busy,
    /// The chat cannot take a follow-up turn; `message_id` when the notice was saved first.
    Unavailable {
        reason: String,
        message_id: Option<String>,
    },
}

/// `WorkflowResumeTurnOutcome`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowResumeTurnOutcome {
    /// The chat's running turn (`stream_id`) can resume this workflow and took the notice.
    Queued { message_id: String, stream_id: String },
    /// A resume turn started for the notice.
    Started { stream_id: String, message_id: Option<String> },
    /// No turn that can resume the workflow took it; nothing will run it now.
    Unavailable { reason: String },
}

/// `WorkflowResumeTurnDeps`.
#[async_trait]
pub trait WorkflowResumeTurnDeps: Send + Sync {
    /// Queue the notice into the chat's running turn, only when that turn can call
    /// `resume_workflow` for this workflow; `Busy` when a run holds the chat but cannot.
    async fn queue_into_resuming_run(&self, post: &AgentNoticePost, workflow_id: &str) -> QueueIntoRunResult;
    /// Start a turn run as `workflowResumeGeneration(workflow_id)`. With `post`, its notice is
    /// appended first; without, the newest saved message is it.
    async fn start_resume_turn(
        &self,
        chat_id: &str,
        post: Option<&AgentNoticePost>,
        workflow_id: &str,
    ) -> StartTurnResult;
}

/// `startWorkflowResumeTurn`: hands a workflow resume to a turn that can run it — the chat's
/// running turn when that turn may call `resume_workflow`, else a resume turn of its own. Never a
/// turn that would refuse the call, and never only a recorded notice.
pub async fn start_workflow_resume_turn(
    deps: &dyn WorkflowResumeTurnDeps,
    post: &AgentNoticePost,
    workflow_id: &str,
) -> WorkflowResumeTurnOutcome {
    let unavailable = |reason: &str| WorkflowResumeTurnOutcome::Unavailable { reason: reason.to_owned() };
    let queued = deps.queue_into_resuming_run(post, workflow_id).await;
    let saved = match queued {
        QueueIntoRunResult::Queued { message_id, stream_id } => {
            // The handoff follows the run that took it until that run ends.
            return match stream_id {
                Some(stream_id) => WorkflowResumeTurnOutcome::Queued { message_id, stream_id },
                None => unavailable("The chat's running turn could not be followed. Resume again when it ends."),
            };
        }
        QueueIntoRunResult::Busy { .. } => {
            return unavailable("The chat is running a turn that cannot resume workflows. Resume again when it ends.");
        }
        QueueIntoRunResult::Rejected => {
            return unavailable("The chat's running turn did not take the resume. Resume again when it ends.");
        }
        QueueIntoRunResult::Saved { .. } => true,
        QueueIntoRunResult::NoRun => false,
    };
    // Saved just as the run ended: a resume turn answers the saved notice.
    match deps.start_resume_turn(&post.chat_id, if saved { None } else { Some(post) }, workflow_id).await {
        StartTurnResult::Started { stream_id, message_id } => {
            WorkflowResumeTurnOutcome::Started { stream_id, message_id }
        }
        StartTurnResult::Busy => unavailable("Another turn started in the chat. Resume again when it ends."),
        StartTurnResult::Unavailable { reason, .. } => WorkflowResumeTurnOutcome::Unavailable { reason },
    }
}

/// Starts the turn for one resume notice (`ports.start`).
pub type WorkflowResumeTurnStartFn = Arc<
    dyn Fn(AgentNoticePost, String) -> Pin<Box<dyn Future<Output = WorkflowResumeTurnOutcome> + Send>> + Send + Sync,
>;
/// True once the run `stream_id` ended; false while it still runs (`ports.turnSettled`).
pub type WorkflowResumeTurnSettledFn = Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>;

/// Told when a chat's resume notice changes (`ports.onChanged`).
pub type WorkflowResumeChatChangedFn = Arc<dyn Fn(&str) + Send + Sync>;

/// `createWorkflowResumeTurnDelivery`: the handoff's `deliver` port over a turn starter.
pub fn create_workflow_resume_turn_delivery(
    start: WorkflowResumeTurnStartFn,
    turn_settled: WorkflowResumeTurnSettledFn,
    on_changed: Option<WorkflowResumeChatChangedFn>,
) -> DeliverWorkflowResumeFn {
    Arc::new(move |prepared, trigger| {
        let (start, turn_settled, on_changed) = (Arc::clone(&start), Arc::clone(&turn_settled), on_changed.clone());
        Box::pin(async move {
            let workflow = &prepared.workflow;
            let reused_count = prepared.reused_steps.len();
            let plural = if reused_count == 1 { "" } else { "s" };
            let steps = format!("{reused_count} step{plural}");
            let title = if trigger == WorkflowResumeMode::AutoResume {
                format!("Resuming interrupted workflow ({steps} reusable)")
            } else {
                format!("Workflow resume requested ({steps} reusable)")
            };
            let label = workflow.descriptor.label.as_deref().unwrap_or(&workflow.workflow_id);
            let summary = format!("Workflow \"{label}\" has {reused_count} verified reusable step{plural}.");
            if let Some(changed) = &on_changed {
                changed(&workflow.chat_id);
            }
            let notice = aiden_shared::follow_through::agent_notice(
                aiden_shared::follow_through::AgentNoticeSource::Subagent,
                aiden_shared::follow_through::AgentNoticeTone::Info,
                &title,
                &summary,
                false,
            )
            .ok()?;
            let post = AgentNoticePost {
                chat_id: workflow.chat_id.clone(),
                notice,
                text: format!(
                    "{summary} Continue by calling subagent({{ action: \"resume_workflow\", workflowId: \"{}\" }}).",
                    workflow.workflow_id
                ),
                wake: true,
            };
            let outcome = start(post, workflow.workflow_id.clone()).await;
            if let Some(changed) = &on_changed {
                changed(&workflow.chat_id);
            }
            let stream_id = match outcome {
                WorkflowResumeTurnOutcome::Queued { stream_id, .. }
                | WorkflowResumeTurnOutcome::Started { stream_id, .. } => stream_id,
                WorkflowResumeTurnOutcome::Unavailable { .. } => return None,
            };
            Some(WorkflowResumeDelivery {
                turn_ended: Box::pin(async move {
                    // Still running: keep following that run.
                    while !turn_settled(stream_id.clone()).await {}
                }),
            })
        })
    })
}
