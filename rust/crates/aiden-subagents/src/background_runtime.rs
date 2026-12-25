//! Background subagent lifecycle state machine, coordinator, runtime, and coalesced notices
//! (1:1 port of `background-lifecycle-v2.ts`, `background-subagent-coordinator-v2.ts`,
//! `background-subagent-runtime-core.ts`, and `background-subagent-notices.ts`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use aiden_core::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, Notify};

use crate::authority_v2::SubagentAuthorityV2;
use crate::control_v2::{
    BackgroundControlBridge, SubagentControlChatScope, SubagentControlResultV2, TrackedSubagentRunInfo,
};
use crate::management_v2::SubagentManagementRequestV2;
use crate::run_store_v2::{
    BackgroundSubagentEventKindV2, BackgroundSubagentEventV2, BackgroundSubagentManifestV2, BackgroundSubagentRunV2,
    BackgroundSubagentSteerV2, MAX_BACKGROUND_EVENTS_V2, MAX_BACKGROUND_STEER_CHARS_V2, MAX_BACKGROUND_STEERS_V2,
    MAX_BACKGROUND_TASK_PREVIEW_CHARS_V2, MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2, MAX_BACKGROUND_WAIT_MS_V2,
};
use crate::safe_text::{collapse_subagent_text_to_single_line, sanitize_subagent_text};
use crate::wire::{SubagentContextModeV2, SubagentExecutionModeV2, SubagentRunSnapshotV2, SubagentRunStateV2};

pub const MAX_BACKGROUND_TASK_CHARS_V2: usize = 8_000;
pub const MAX_SUBAGENT_NOTICE_REPORT_CHARS: usize = 8_000;
/// TS `SUBAGENT_NOTICE_COALESCE_MS`: a group's first terminal run waits this long for siblings.
pub const SUBAGENT_NOTICE_COALESCE_MS: u64 = 10_000;
pub const MAX_NEEDS_ATTENTION_ACTIVITY_CHARS: usize = 160;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait BackgroundSubagentStorePort: Send + Sync {
    fn get<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<Option<BackgroundSubagentRunV2>, String>>;
    fn put<'a>(
        &'a self,
        run: BackgroundSubagentRunV2,
        expected_revision: Option<u64>,
    ) -> BoxFuture<'a, Result<bool, String>>;
    fn list<'a>(&'a self) -> BoxFuture<'a, Result<Vec<BackgroundSubagentRunV2>, String>>;
}

/// Simple in-memory store for testing and ephemeral contexts.
#[derive(Default)]
pub struct MemoryBackgroundSubagentStore {
    records: Mutex<HashMap<String, BackgroundSubagentRunV2>>,
    fail: Mutex<bool>,
    reject_cas: Mutex<bool>,
}

impl MemoryBackgroundSubagentStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn set_fail(&self, fail: bool) {
        *self.fail.lock().await = fail;
    }

    pub async fn set_reject_cas(&self, reject: bool) {
        *self.reject_cas.lock().await = reject;
    }

    pub async fn snapshot_record(&self, run_id: &str) -> Option<BackgroundSubagentRunV2> {
        self.records.lock().await.get(run_id).cloned()
    }

    pub async fn overwrite_raw(&self, run: BackgroundSubagentRunV2) {
        self.records.lock().await.insert(run.snapshot.run_id.clone(), run);
    }
}

impl BackgroundSubagentStorePort for MemoryBackgroundSubagentStore {
    fn get<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<Option<BackgroundSubagentRunV2>, String>> {
        Box::pin(async move { Ok(self.records.lock().await.get(run_id).cloned()) })
    }

    fn put<'a>(
        &'a self,
        run: BackgroundSubagentRunV2,
        expected_revision: Option<u64>,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            if *self.fail.lock().await {
                return Err("Background run durability failed.".to_owned());
            }
            if *self.reject_cas.lock().await && expected_revision.is_some() {
                return Ok(false);
            }
            let mut guard = self.records.lock().await;
            let current = guard.get(&run.snapshot.run_id);
            let ok = match expected_revision {
                None => current.is_none(),
                Some(rev) => current.is_some_and(|c| c.snapshot.revision == rev),
            };
            if !ok {
                return Ok(false);
            }
            guard.insert(run.snapshot.run_id.clone(), run);
            Ok(true)
        })
    }

    fn list<'a>(&'a self) -> BoxFuture<'a, Result<Vec<BackgroundSubagentRunV2>, String>> {
        Box::pin(async move { Ok(self.records.lock().await.values().cloned().collect()) })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundManagementRequest {
    pub action: BackgroundManagementAction,
    pub run_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub owner_document_id: Option<String>,
    pub authority_revision: u32,
    pub expected_revision: u64,
    pub timeout_ms: Option<u64>,
    pub instruction: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundManagementAction {
    Status,
    Wait,
    Stop,
    Steer,
}

#[derive(Debug, Clone)]
pub struct AcceptBackgroundRunInput {
    pub authority: SubagentAuthorityV2,
    pub snapshot: SubagentRunSnapshotV2,
    pub task: String,
    pub group_id: Option<String>,
    pub resumed_from_run_id: Option<String>,
}

/// The digest-only manifest metadata TS `prepared` carries into the V2 manifest
/// (`outputSchemaDigest`, `acceptancePolicyDigest`, `customAgentName`, `customAgentDigest`):
/// a retry or resume after restart checks them and fails closed when the original schema,
/// gate or agent is no longer available.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackgroundManifestMetadata {
    pub output_schema_digest: Option<String>,
    pub acceptance_policy_digest: Option<String>,
    pub custom_agent_name: Option<String>,
    pub custom_agent_digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundAcceptanceReceipt {
    pub accepted: bool,
    pub run_id: String,
    pub revision: u64,
    pub state: SubagentRunStateV2,
}

pub type BackgroundLifecycleCallback = Arc<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync>;

#[derive(Default)]
pub struct BackgroundLifecycleHooks {
    pub stop: Option<BackgroundLifecycleCallback>,
    pub steer: Option<BackgroundLifecycleCallback>,
}

fn allowed_transition(from: SubagentRunStateV2, to: SubagentRunStateV2) -> bool {
    use SubagentRunStateV2 as S;
    matches!(
        (from, to),
        (S::Queued, S::Starting | S::Stopped | S::Interrupted | S::Failed | S::Unknown)
            | (S::Starting, S::Running | S::Stopped | S::Interrupted | S::Failed | S::TimedOut | S::Unknown)
            | (
                S::Running,
                S::NeedsAttention | S::Completed | S::Failed | S::TimedOut | S::Interrupted | S::Stopped | S::Unknown
            )
            | (S::NeedsAttention, S::Running | S::Stopped | S::Interrupted | S::Failed | S::TimedOut | S::Unknown)
    )
}

fn sanitize_needs_attention_activity(raw: &str) -> String {
    let single = collapse_subagent_text_to_single_line(&sanitize_subagent_text(raw));
    if single.is_empty() {
        return "Needs attention.".to_owned();
    }
    if single.chars().count() <= MAX_NEEDS_ATTENTION_ACTIVITY_CHARS {
        return single;
    }
    let truncated: String = single.chars().take(MAX_NEEDS_ATTENTION_ACTIVITY_CHARS - 3).collect();
    format!("{}...", truncated.trim_end())
}

fn truncate_chars(s: &str, max: usize) -> (String, bool) {
    if s.chars().count() <= max { (s.to_owned(), false) } else { (s.chars().take(max).collect(), true) }
}

fn append_bounded_event(
    events: &mut Vec<BackgroundSubagentEventV2>,
    at: i64,
    kind: BackgroundSubagentEventKindV2,
    state: SubagentRunStateV2,
    is_required_terminal: bool,
) -> Result<(), String> {
    if events.len() >= MAX_BACKGROUND_EVENTS_V2 {
        if is_required_terminal {
            // Retain bounded ledger size by dropping the oldest non-terminal entry.
            events.remove(0);
        } else {
            return Err("Background subagent event ledger is full.".to_owned());
        }
    }
    let next_seq = events.last().map_or(1, |e| e.sequence + 1);
    events.push(BackgroundSubagentEventV2 { sequence: next_seq, at, kind, state });
    Ok(())
}

/// `BackgroundSubagentLifecycleV2`: CAS-backed durable state machine for background runs.
pub struct BackgroundSubagentLifecycleV2 {
    store: Arc<dyn BackgroundSubagentStorePort>,
    hooks: BackgroundLifecycleHooks,
    clock: Arc<dyn Clock>,
    full_tasks: Mutex<HashMap<String, String>>,
}

impl BackgroundSubagentLifecycleV2 {
    pub fn new(
        store: Arc<dyn BackgroundSubagentStorePort>,
        hooks: BackgroundLifecycleHooks,
        clock: Option<Arc<dyn Clock>>,
    ) -> Self {
        Self {
            store,
            hooks,
            clock: clock.unwrap_or_else(|| Arc::new(SystemClock::new())),
            full_tasks: Mutex::new(HashMap::new()),
        }
    }

    pub async fn full_task(&self, run_id: &str) -> Option<String> {
        self.full_tasks.lock().await.get(run_id).cloned()
    }

    pub async fn get(&self, run_id: &str) -> Result<Option<BackgroundSubagentRunV2>, String> {
        self.store.get(run_id).await
    }

    pub async fn list(&self) -> Result<Vec<BackgroundSubagentRunV2>, String> {
        self.store.list().await
    }

    pub async fn accept(&self, input: AcceptBackgroundRunInput) -> Result<BackgroundAcceptanceReceipt, String> {
        self.accept_with_manifest(input, BackgroundManifestMetadata::default()).await
    }

    /// `accept` that also records the launch's digest-only manifest metadata.
    pub async fn accept_with_manifest(
        &self,
        input: AcceptBackgroundRunInput,
        metadata: BackgroundManifestMetadata,
    ) -> Result<BackgroundAcceptanceReceipt, String> {
        // Slice A2a invariants: fresh, depth-1, non-delegating.
        if input.authority.context != SubagentContextModeV2::Fresh
            || input.authority.depth != 1
            || input.authority.parent_run_id.is_some()
            || input.authority.capabilities.delegation
        {
            return Err("Background subagents must be fresh, depth-1, and non-delegating.".to_owned());
        }
        let now = self.clock.now_ms();
        if input.authority.expires_at <= now || input.snapshot.depth != 1 || input.snapshot.parent_run_id.is_some() {
            return Err("Invalid background launch acceptance: authority expired or invalid lineage.".to_owned());
        }
        if input.task.trim().is_empty() || input.task.chars().count() > MAX_BACKGROUND_TASK_CHARS_V2 {
            return Err("Invalid background task: must be 1..=8000 characters.".to_owned());
        }
        if input.resumed_from_run_id.as_deref() == Some(input.snapshot.run_id.as_str()) {
            return Err("Background run cannot resume from itself.".to_owned());
        }

        let safe_task_full = sanitize_subagent_text(&input.task);
        let (task_preview, _) = truncate_chars(
            &collapse_subagent_text_to_single_line(&safe_task_full),
            MAX_BACKGROUND_TASK_PREVIEW_CHARS_V2,
        );

        let mut snap = input.snapshot;
        snap.label = collapse_subagent_text_to_single_line(&sanitize_subagent_text(&snap.label));
        snap.activity =
            snap.activity.as_deref().map(|a| collapse_subagent_text_to_single_line(&sanitize_subagent_text(a)));
        snap.task_preview = task_preview.clone();
        snap.state = SubagentRunStateV2::Queued;
        snap.execution = SubagentExecutionModeV2::Background;
        snap.revision = 1;

        let record = BackgroundSubagentRunV2 {
            version: 2,
            snapshot: snap.clone(),
            manifest: BackgroundSubagentManifestV2 {
                version: 2,
                execution: SubagentExecutionModeV2::Background,
                context: SubagentContextModeV2::Fresh,
                reusable_authority: false,
                accepted_at: now,
                task: task_preview,
                authority: input.authority,
                output_schema_digest: metadata.output_schema_digest,
                acceptance_policy_digest: metadata.acceptance_policy_digest,
                custom_agent_name: metadata.custom_agent_name,
                custom_agent_digest: metadata.custom_agent_digest,
            },
            events: vec![BackgroundSubagentEventV2 {
                sequence: 1,
                at: now,
                kind: BackgroundSubagentEventKindV2::Accepted,
                state: SubagentRunStateV2::Queued,
            }],
            steering: Vec::new(),
            wait_count: 0,
            waited_ms: 0,
            group_id: input.group_id.or_else(|| Some(snap.group_id.clone())),
            resumed_from_run_id: input.resumed_from_run_id,
            worktree_owner_run_id: None,
            structured_output_status: None,
            acceptance_status: None,
            terminal_report: None,
            report_truncated: None,
            notice_delivered: Some(false),
        };

        let saved = self.store.put(record, None).await?;
        if !saved {
            return Err("Background run already exists.".to_owned());
        }
        self.full_tasks.lock().await.insert(snap.run_id.clone(), safe_task_full);

        Ok(BackgroundAcceptanceReceipt {
            accepted: true,
            run_id: snap.run_id,
            revision: 1,
            state: SubagentRunStateV2::Queued,
        })
    }

    fn verify_proof(run: &BackgroundSubagentRunV2, req: &BackgroundManagementRequest) -> Result<(), String> {
        let auth = &run.manifest.authority;
        let doc_ok = req.owner_document_id.as_deref().is_none_or(|d| d == auth.owner_document_id);
        if auth.chat_id != req.chat_id
            || auth.workspace_id != req.workspace_id
            || !doc_ok
            || auth.authority_revision != req.authority_revision
            || run.snapshot.revision != req.expected_revision
        {
            return Err("Background run ownership or revision mismatch.".to_owned());
        }
        Ok(())
    }

    pub async fn transition(
        &self,
        req: &BackgroundManagementRequest,
        next_state: SubagentRunStateV2,
        activity: &str,
    ) -> Result<BackgroundSubagentRunV2, String> {
        let mut run = self.store.get(&req.run_id).await?.ok_or_else(|| "Background run not found.".to_owned())?;
        Self::verify_proof(&run, req)?;
        if !allowed_transition(run.snapshot.state, next_state) {
            return Err(format!("Invalid background state transition {:?} -> {:?}.", run.snapshot.state, next_state));
        }
        let now = self.clock.now_ms();
        let is_terminal = next_state.is_terminal();
        if !is_terminal && run.manifest.authority.expires_at <= now {
            return Err("Background run authority has expired.".to_owned());
        }

        let expected = run.snapshot.revision;
        run.snapshot.revision += 1;
        run.snapshot.state = next_state;
        run.snapshot.updated_at = now;
        if next_state == SubagentRunStateV2::NeedsAttention {
            run.snapshot.activity = Some(sanitize_needs_attention_activity(activity));
        } else if !activity.is_empty() {
            run.snapshot.activity = Some(collapse_subagent_text_to_single_line(&sanitize_subagent_text(activity)));
        }
        if is_terminal {
            run.snapshot.finished_at = Some(now);
            self.full_tasks.lock().await.remove(&run.snapshot.run_id);
        }
        let kind = BackgroundSubagentEventKindV2::Transition;
        append_bounded_event(&mut run.events, now, kind, next_state, is_terminal)?;

        let saved = self.store.put(run.clone(), Some(expected)).await?;
        if !saved {
            return Err("Background run revision changed concurrently.".to_owned());
        }
        Ok(run)
    }

    pub async fn complete(
        &self,
        req: &BackgroundManagementRequest,
        terminal_state: SubagentRunStateV2,
        report: Option<&str>,
    ) -> Result<BackgroundSubagentRunV2, String> {
        self.complete_with_warning(req, terminal_state, report, None).await
    }

    pub async fn complete_with_warning(
        &self,
        req: &BackgroundManagementRequest,
        terminal_state: SubagentRunStateV2,
        report: Option<&str>,
        warning: Option<&str>,
    ) -> Result<BackgroundSubagentRunV2, String> {
        self.complete_with_worktree_summary(req, terminal_state, report, warning, None).await
    }

    /// `complete(proof, outcome, { ..., worktreeSummary })`: the run's finalized isolated
    /// worktree summary is validated and recorded on the terminal snapshot.
    pub async fn complete_with_worktree_summary(
        &self,
        req: &BackgroundManagementRequest,
        terminal_state: SubagentRunStateV2,
        report: Option<&str>,
        warning: Option<&str>,
        worktree_summary: Option<crate::wire::SubagentWorktreeSummary>,
    ) -> Result<BackgroundSubagentRunV2, String> {
        self.complete_inner(req, terminal_state, report, warning, worktree_summary, false, None).await
    }

    #[allow(clippy::too_many_arguments, reason = "TS complete(proof, outcome, options) with each option spelled out")]
    async fn complete_inner(
        &self,
        req: &BackgroundManagementRequest,
        terminal_state: SubagentRunStateV2,
        report: Option<&str>,
        warning: Option<&str>,
        worktree_summary: Option<crate::wire::SubagentWorktreeSummary>,
        report_already_truncated: bool,
        structured_output_status: Option<crate::run_store_v2::SubagentStructuredOutputStatus>,
    ) -> Result<BackgroundSubagentRunV2, String> {
        if !terminal_state.is_terminal() {
            return Err("complete() requires a terminal state.".to_owned());
        }
        let mut run = self.store.get(&req.run_id).await?.ok_or_else(|| "Background run not found.".to_owned())?;
        Self::verify_proof(&run, req)?;
        if !allowed_transition(run.snapshot.state, terminal_state) {
            return Err("Invalid terminal transition.".to_owned());
        }
        let now = self.clock.now_ms();
        let expected = run.snapshot.revision;
        run.snapshot.revision += 1;
        run.snapshot.state = terminal_state;
        run.snapshot.updated_at = now;
        run.snapshot.finished_at = Some(now);
        if let Some(raw_warn) = warning {
            let safe_act = sanitize_needs_attention_activity(raw_warn);
            run.snapshot.activity = Some(safe_act);
        }
        if let Some(raw_report) = report {
            // TS `projectBackgroundTerminalReportV2`.
            let (terminal_report, truncated) = project_background_terminal_report_v2(raw_report);
            run.report_truncated =
                (terminal_report.is_some() && (truncated || report_already_truncated)).then_some(true);
            run.terminal_report = terminal_report;
        }
        // TS: a structured-output status needs the manifest's schema or acceptance digest.
        if let Some(status) = structured_output_status
            && (run.manifest.output_schema_digest.is_some() || run.manifest.acceptance_policy_digest.is_some())
        {
            run.structured_output_status = Some(status);
        }
        if let Some(summary) = worktree_summary {
            let parsed = serde_json::to_value(&summary)
                .ok()
                .and_then(|v| crate::management_v2::parse_subagent_worktree_summary(&v))
                .ok_or_else(|| "Invalid background worktree summary.".to_owned())?;
            run.snapshot.worktree_summary = Some(parsed);
        }
        append_bounded_event(&mut run.events, now, BackgroundSubagentEventKindV2::Transition, terminal_state, true)?;

        let saved = self.store.put(run.clone(), Some(expected)).await?;
        if !saved {
            return Err("Background run revision changed concurrently.".to_owned());
        }
        self.full_tasks.lock().await.remove(&run.snapshot.run_id);
        Ok(run)
    }

    /// TS `complete(proof, outcome, { report, reportTruncated, structuredOutputStatus,
    /// worktreeSummary })` for a settled child's [`BackgroundChildCompletion`].
    pub async fn complete_with_outcome(
        &self,
        req: &BackgroundManagementRequest,
        completion: &BackgroundChildCompletion,
        worktree_summary: Option<crate::wire::SubagentWorktreeSummary>,
    ) -> Result<BackgroundSubagentRunV2, String> {
        self.complete_inner(
            req,
            completion.state,
            completion.report.as_deref(),
            completion.activity.as_deref(),
            worktree_summary,
            completion.report_truncated,
            completion.structured_output_status,
        )
        .await
    }

    /// `recordVerificationProgress(statusProof, update)`: an active run's acceptance gate
    /// progress (the `verifying` milestone, monotonic `acceptanceStatus` / `watchdogStatus`, and
    /// the visible activity) while its verify command / reviewer run.
    pub async fn record_verification_progress(
        &self,
        run_id: &str,
        update: &BackgroundVerificationProgress,
    ) -> Result<BackgroundSubagentRunV2, String> {
        let mut run = self.store.get(run_id).await?.ok_or_else(|| "Background run not found.".to_owned())?;
        if !matches!(
            run.snapshot.state,
            SubagentRunStateV2::Queued
                | SubagentRunStateV2::Starting
                | SubagentRunStateV2::Running
                | SubagentRunStateV2::NeedsAttention
        ) {
            return Err("Only active background subagents may update acceptance progress.".to_owned());
        }
        let now = self.clock.now_ms();
        if now < run.snapshot.updated_at {
            return Err("Background lifecycle clock moved backwards.".to_owned());
        }
        if update.acceptance_status.is_some()
            && !crate::wire::subagent_acceptance_status_progresses(
                run.snapshot.acceptance_status,
                update.acceptance_status,
            )
        {
            return Err("Invalid background acceptance status transition.".to_owned());
        }
        if update.watchdog_status.is_some()
            && !crate::wire::subagent_watchdog_status_progresses(run.snapshot.watchdog_status, update.watchdog_status)
        {
            return Err("Invalid background watchdog status transition.".to_owned());
        }
        let expected = run.snapshot.revision;
        run.snapshot.revision += 1;
        run.snapshot.updated_at = now;
        if let Some(milestone) = update.milestone {
            let list = run.snapshot.milestones.get_or_insert_with(Vec::new);
            if list.last() != Some(&milestone) && list.len() < crate::wire::MAX_SUBAGENT_MILESTONES {
                list.push(milestone);
            }
        }
        if let Some(status) = update.acceptance_status {
            run.snapshot.acceptance_status = Some(status);
            // TS `complete(..., { acceptanceStatus })` keeps the run-level verdict the notice reads.
            run.acceptance_status = Some(status);
        }
        if let Some(status) = update.watchdog_status {
            run.snapshot.watchdog_status = Some(status);
        }
        if let Some(activity) = update.activity.as_deref() {
            run.snapshot.activity = Some(sanitize_needs_attention_activity(activity));
        }
        let saved = self.store.put(run.clone(), Some(expected)).await?;
        if !saved {
            return Err("Background run revision changed concurrently.".to_owned());
        }
        Ok(run)
    }

    pub async fn update_progress_activity(
        &self,
        run_id: &str,
        raw_activity: &str,
    ) -> Result<BackgroundSubagentRunV2, String> {
        let mut run = self.store.get(run_id).await?.ok_or_else(|| "Background run not found.".to_owned())?;
        if run.snapshot.state.is_terminal() {
            return Err("Cannot update activity on terminal background run.".to_owned());
        }
        let expected = run.snapshot.revision;
        let now = self.clock.now_ms();
        run.snapshot.revision += 1;
        run.snapshot.updated_at = now;
        run.snapshot.activity = Some(sanitize_needs_attention_activity(raw_activity));
        let saved = self.store.put(run.clone(), Some(expected)).await?;
        if !saved {
            return Err("Background run revision changed concurrently.".to_owned());
        }
        Ok(run)
    }

    pub async fn mark_notice_delivered(
        &self,
        req: &BackgroundManagementRequest,
    ) -> Result<(bool, BackgroundSubagentRunV2), String> {
        let mut run = self.store.get(&req.run_id).await?.ok_or_else(|| "Background run not found.".to_owned())?;
        Self::verify_proof(&run, req)?;
        if run.notice_delivered == Some(true) {
            return Ok((false, run));
        }
        let expected = run.snapshot.revision;
        run.notice_delivered = Some(true);
        run.snapshot.revision += 1;
        run.snapshot.updated_at = self.clock.now_ms();
        let saved = self.store.put(run.clone(), Some(expected)).await?;
        if !saved {
            return Err("Background run revision changed concurrently.".to_owned());
        }
        Ok((true, run))
    }

    /// TS `markWorktreeDiscarded(statusProof, worktreeSummary)`: a terminal run records its
    /// discarded worktree summary under a status ownership proof (CAS on the proof's revision).
    pub async fn mark_worktree_discarded(
        &self,
        req: &BackgroundManagementRequest,
        worktree_summary: crate::wire::SubagentWorktreeSummary,
    ) -> Result<BackgroundSubagentRunV2, String> {
        if req.action != BackgroundManagementAction::Status {
            return Err("A status ownership proof is required to update worktree disposition.".to_owned());
        }
        if worktree_summary.disposition != crate::wire::SubagentWorktreeDisposition::Discarded {
            return Err("Invalid discarded worktree summary.".to_owned());
        }
        let mut run = self.store.get(&req.run_id).await?.ok_or_else(|| "Background run not found.".to_owned())?;
        Self::verify_proof(&run, req)?;
        if run.snapshot.state.is_active() {
            return Err("Active background run cannot discard its worktree.".to_owned());
        }
        run.snapshot.revision += 1;
        run.snapshot.worktree_summary = Some(worktree_summary);
        if !self.store.put(run.clone(), Some(req.expected_revision)).await? {
            return Err("Background subagent revision changed before persistence.".to_owned());
        }
        Ok(run)
    }

    pub async fn manage(&self, req: &BackgroundManagementRequest) -> Result<BackgroundSubagentRunV2, String> {
        let mut run = self.store.get(&req.run_id).await?.ok_or_else(|| "Background run not found.".to_owned())?;
        Self::verify_proof(&run, req)?;
        let now = self.clock.now_ms();

        match req.action {
            BackgroundManagementAction::Status => Ok(run),
            BackgroundManagementAction::Wait => {
                let timeout = req.timeout_ms.unwrap_or(0);
                if timeout > MAX_BACKGROUND_WAIT_MS_V2 {
                    return Err("Background wait timeoutMs exceeds limit.".to_owned());
                }
                let expected = run.snapshot.revision;
                run.snapshot.revision += 1;
                run.snapshot.updated_at = now;
                run.wait_count = run.wait_count.saturating_add(1);
                run.waited_ms = run.waited_ms.saturating_add(timeout);
                append_bounded_event(
                    &mut run.events,
                    now,
                    BackgroundSubagentEventKindV2::Wait,
                    run.snapshot.state,
                    false,
                )?;
                let saved = self.store.put(run.clone(), Some(expected)).await?;
                if !saved {
                    return Err("Background run revision changed concurrently.".to_owned());
                }
                Ok(run)
            }
            BackgroundManagementAction::Steer => {
                if run.snapshot.state != SubagentRunStateV2::Running {
                    return Err("Background run cannot be steered unless running.".to_owned());
                }
                if run.steering.len() >= MAX_BACKGROUND_STEERS_V2 {
                    return Err("Background steering ledger is full.".to_owned());
                }
                let raw_instruction =
                    req.instruction.as_deref().ok_or_else(|| "Steer requires an instruction.".to_owned())?;
                if raw_instruction.trim().is_empty() || raw_instruction.chars().count() > MAX_BACKGROUND_STEER_CHARS_V2
                {
                    return Err("Invalid steer instruction.".to_owned());
                }
                let safe_instruction = sanitize_subagent_text(raw_instruction);
                let expected = run.snapshot.revision;
                run.snapshot.revision += 1;
                run.snapshot.updated_at = now;
                let seq = run.steering.len() as u32 + 1;
                run.steering.push(BackgroundSubagentSteerV2 {
                    sequence: seq,
                    at: now,
                    instruction: safe_instruction.clone(),
                    consumed: false,
                });
                append_bounded_event(
                    &mut run.events,
                    now,
                    BackgroundSubagentEventKindV2::Steer,
                    run.snapshot.state,
                    false,
                )?;
                let saved = self.store.put(run.clone(), Some(expected)).await?;
                if !saved {
                    return Err("Background run revision changed concurrently.".to_owned());
                }
                if let Some(hook) = self.hooks.steer.as_ref()
                    && hook(&run.snapshot.run_id, &safe_instruction).is_err()
                {
                    // Hook failure transitions run durably to `unknown`.
                    let mut unknown = run.clone();
                    let rev = unknown.snapshot.revision;
                    unknown.snapshot.revision += 1;
                    unknown.snapshot.state = SubagentRunStateV2::Unknown;
                    unknown.snapshot.finished_at = Some(self.clock.now_ms());
                    drop(append_bounded_event(
                        &mut unknown.events,
                        self.clock.now_ms(),
                        BackgroundSubagentEventKindV2::Transition,
                        SubagentRunStateV2::Unknown,
                        true,
                    ));
                    drop(self.store.put(unknown.clone(), Some(rev)).await);
                    self.full_tasks.lock().await.remove(&unknown.snapshot.run_id);
                    return Ok(unknown);
                }
                Ok(run)
            }
            BackgroundManagementAction::Stop => {
                if run.snapshot.state.is_terminal() {
                    return Ok(run);
                }
                let expected = run.snapshot.revision;
                run.snapshot.revision += 1;
                run.snapshot.state = SubagentRunStateV2::Stopped;
                run.snapshot.updated_at = now;
                run.snapshot.finished_at = Some(now);
                append_bounded_event(
                    &mut run.events,
                    now,
                    BackgroundSubagentEventKindV2::StopRequested,
                    SubagentRunStateV2::Stopped,
                    true,
                )?;
                let saved = self.store.put(run.clone(), Some(expected)).await?;
                if !saved {
                    return Err("Background run revision changed concurrently.".to_owned());
                }
                self.full_tasks.lock().await.remove(&run.snapshot.run_id);
                if let Some(hook) = self.hooks.stop.as_ref() {
                    drop(hook(&run.snapshot.run_id, "stopped by its owner"));
                }
                Ok(run)
            }
        }
    }

    async fn bulk_terminalize<P>(&self, predicate: P, state: SubagentRunStateV2, reason: &str) -> Result<usize, String>
    where
        P: Fn(&BackgroundSubagentRunV2) -> bool,
    {
        let runs = self.store.list().await?;
        let mut count = 0usize;
        for mut run in runs {
            if run.snapshot.state.is_terminal() || !predicate(&run) {
                continue;
            }
            let expected = run.snapshot.revision;
            let now = self.clock.now_ms();
            run.snapshot.revision += 1;
            run.snapshot.state = state;
            run.snapshot.updated_at = now;
            run.snapshot.finished_at = Some(now);
            drop(append_bounded_event(&mut run.events, now, BackgroundSubagentEventKindV2::Reconciled, state, true));
            if self.store.put(run.clone(), Some(expected)).await? {
                self.full_tasks.lock().await.remove(&run.snapshot.run_id);
                if let Some(hook) = self.hooks.stop.as_ref() {
                    drop(hook(&run.snapshot.run_id, reason));
                }
                count += 1;
            }
        }
        Ok(count)
    }

    pub async fn reconcile_startup(&self) -> Result<usize, String> {
        self.bulk_terminalize(|_| true, SubagentRunStateV2::Interrupted, "interrupted at startup").await
    }

    pub async fn chat_deleted(&self, chat_id: &str) -> Result<usize, String> {
        self.bulk_terminalize(|r| r.snapshot.chat_id == chat_id, SubagentRunStateV2::Stopped, "chat was deleted").await
    }

    pub async fn workspace_revoked(&self, workspace_id: &str) -> Result<usize, String> {
        self.bulk_terminalize(
            |r| r.snapshot.workspace_id == workspace_id,
            SubagentRunStateV2::Stopped,
            "workspace access was revoked",
        )
        .await
    }

    pub async fn shutdown(&self) -> Result<usize, String> {
        self.bulk_terminalize(|_| true, SubagentRunStateV2::Interrupted, "shutting down").await
    }
}

/// The update of [`BackgroundSubagentLifecycleV2::record_verification_progress`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackgroundVerificationProgress {
    pub activity: Option<String>,
    pub milestone: Option<crate::wire::SubagentMilestoneKind>,
    pub acceptance_status: Option<crate::wire::SubagentAcceptanceStatus>,
    pub watchdog_status: Option<crate::wire::SubagentWatchdogStatus>,
}

#[derive(Debug, Clone)]
pub struct BackgroundChildCompletion {
    pub state: SubagentRunStateV2,
    pub report: Option<String>,
    /// TS outcome `reportTruncated` (the child's summary was already cut).
    pub report_truncated: bool,
    /// TS outcome `structuredOutputStatus`.
    pub structured_output_status: Option<crate::run_store_v2::SubagentStructuredOutputStatus>,
    /// TS outcome `activity` for a non-completed child (its warning), else the default.
    pub activity: Option<String>,
}

impl BackgroundChildCompletion {
    /// A completion carrying only a state and a report (no structured output).
    pub fn new(state: SubagentRunStateV2, report: Option<String>) -> Self {
        Self { state, report, report_truncated: false, structured_output_status: None, activity: None }
    }
}

/// TS runtime-core `outcomeFromTaskResult`: a settled child's terminal outcome. A completed
/// child with verified structured output reports through
/// [`crate::structured_output::format_background_structured_report`] (redacted compact JSON kept
/// intact under `Verified structured output (JSON):`, or an omission note).
pub fn background_outcome_from_task_result(result: &crate::contracts::SubagentTaskResult) -> BackgroundChildCompletion {
    use crate::contracts::SubagentTaskStatus;
    let state = match result.status {
        SubagentTaskStatus::Completed => SubagentRunStateV2::Completed,
        SubagentTaskStatus::Failed => SubagentRunStateV2::Failed,
        SubagentTaskStatus::TimedOut => SubagentRunStateV2::TimedOut,
        SubagentTaskStatus::Interrupted => SubagentRunStateV2::Interrupted,
    };
    let mut report = Some(result.summary.clone()).filter(|s| !s.is_empty());
    let mut report_truncated = result.summary_truncated == Some(true);
    if state == SubagentRunStateV2::Completed
        && result.structured_output_status.as_deref() == Some("valid")
        && let Some(value) = result.structured_output.as_ref()
    {
        let formatted = crate::structured_output::format_background_structured_report(
            &result.summary,
            value,
            MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2,
        );
        report = Some(formatted.report);
        report_truncated = formatted.report_truncated || report_truncated;
    }
    let activity = match state {
        SubagentRunStateV2::Completed => None,
        _ => result.warning.clone(),
    };
    let structured_output_status = result
        .structured_output_status
        .as_ref()
        .and_then(|s| serde_json::from_value(serde_json::Value::String(s.clone())).ok());
    BackgroundChildCompletion { state, report, report_truncated, structured_output_status, activity }
}

/// TS `projectBackgroundTerminalReportV2`: sanitize, redact, and bound a terminal background
/// report to <= 8,000 chars (`(terminal_report, report_truncated)`).
pub fn project_background_terminal_report_v2(report: &str) -> (Option<String>, bool) {
    use crate::structured_output::{js_len, js_prefix};
    let without_nul = report.replace('\0', "");
    let mut safe = sanitize_subagent_text(&without_nul);
    if safe.trim().is_empty() {
        return (None, false);
    }
    if js_len(&safe) <= MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2 {
        return (Some(safe), false);
    }
    let marker = "\n\n... [truncated] ...";
    let mut attempt = 0;
    while attempt < 8 && js_len(&safe) > MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2 {
        let end = MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2.saturating_sub(js_len(marker));
        safe = sanitize_subagent_text(&format!("{}{marker}", js_prefix(&safe, end)));
        attempt += 1;
    }
    if safe.trim().is_empty()
        || js_len(&safe) > MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2
        || sanitize_subagent_text(&safe) != safe
    {
        return (Some("[REDACTED TEXT]".to_owned()), true);
    }
    (Some(safe), true)
}

pub trait BackgroundChildDriver: Send + Sync {
    fn create_child(&self, run: &BackgroundSubagentRunV2) -> Result<(), String>;
    fn start_child<'a>(
        &'a self,
        run: BackgroundSubagentRunV2,
        full_task: String,
        safe_boundary: Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>,
    ) -> BoxFuture<'a, Result<BackgroundChildCompletion, String>>;
    fn deliver_steer(&self, run_id: &str, instruction: &str);
    fn stop_child(&self, run_id: &str, reason: &str);
    fn on_terminal(&self, _run: &BackgroundSubagentRunV2) {}
    fn on_needs_attention(&self, _run: &BackgroundSubagentRunV2) {}
    fn on_snapshot(&self, _snapshot: &SubagentRunSnapshotV2) {}
    fn on_launched_analytics(&self, _role: crate::wire::SubagentRole) {}
    /// TS `childOutcome.worktreeSummary`: the summary the child's settle finalized (taken once,
    /// right after `start_child`). Default: none.
    fn take_worktree_summary(&self, _run_id: &str) -> Option<crate::wire::SubagentWorktreeSummary> {
        None
    }
}

struct ActiveBackgroundEntry {
    chat_id: String,
    workspace_id: String,
    child_created: bool,
    pending_steers: VecDeque<String>,
    stopped: bool,
    terminal_notify: Arc<Notify>,
    /// TS `entry.tail` / `enqueue(entry, operation)`: every lifecycle write to an active run
    /// (needs-attention, resume, verification progress, activity, management, completion) runs
    /// one at a time, so a write never loses its revision CAS to a concurrent one.
    write_queue: Arc<tokio::sync::Mutex<()>>,
}

/// TS `enqueue(entry, ...)`: waits for the run's earlier writes; `None` once it is not active.
async fn active_write_turn(
    active: &Mutex<HashMap<String, ActiveBackgroundEntry>>,
    run_id: &str,
) -> Option<tokio::sync::OwnedMutexGuard<()>> {
    let queue = active.lock().await.get(run_id).map(|e| Arc::clone(&e.write_queue))?;
    Some(queue.lock_owned().await)
}

#[derive(Default)]
struct InvalidationState {
    blocked_chats: HashMap<String, usize>,
    blocked_workspaces: HashMap<String, usize>,
    reconciling_startup: usize,
    shutting_down: bool,
    chat_epochs: HashMap<String, u64>,
    workspace_epochs: HashMap<String, u64>,
    shutdown_epoch: u64,
    startup_epoch: u64,
}

impl InvalidationState {
    fn check_active_barrier(&self, chat_id: &str, workspace_id: &str) -> Option<&'static str> {
        if self.shutting_down {
            return Some("Cannot launch background subagent while shutting down.");
        }
        if self.reconciling_startup > 0 {
            return Some("Cannot launch background subagent while interrupted at startup.");
        }
        if self.blocked_chats.get(chat_id).copied().unwrap_or(0) > 0 {
            return Some("Cannot launch background subagent because chat was deleted.");
        }
        if self.blocked_workspaces.get(workspace_id).copied().unwrap_or(0) > 0 {
            return Some("Cannot launch background subagent because workspace access was revoked.");
        }
        None
    }

    fn snapshot_epochs(&self, chat_id: &str, workspace_id: &str) -> (u64, u64, u64, u64) {
        (
            self.chat_epochs.get(chat_id).copied().unwrap_or(0),
            self.workspace_epochs.get(workspace_id).copied().unwrap_or(0),
            self.shutdown_epoch,
            self.startup_epoch,
        )
    }

    fn detect_epoch_invalidation(
        &self,
        chat_id: &str,
        workspace_id: &str,
        before: (u64, u64, u64, u64),
    ) -> Option<(SubagentRunStateV2, &'static str)> {
        if self.shutting_down || self.shutdown_epoch != before.2 {
            return Some((SubagentRunStateV2::Interrupted, "shutting down"));
        }
        if self.reconciling_startup > 0 || self.startup_epoch != before.3 {
            return Some((SubagentRunStateV2::Interrupted, "interrupted at startup"));
        }
        if self.blocked_chats.get(chat_id).copied().unwrap_or(0) > 0
            || self.chat_epochs.get(chat_id).copied().unwrap_or(0) != before.0
        {
            return Some((SubagentRunStateV2::Stopped, "chat was deleted"));
        }
        if self.blocked_workspaces.get(workspace_id).copied().unwrap_or(0) > 0
            || self.workspace_epochs.get(workspace_id).copied().unwrap_or(0) != before.1
        {
            return Some((SubagentRunStateV2::Stopped, "workspace access was revoked"));
        }
        None
    }
}

/// `BackgroundSubagentCoordinatorV2`: owns unique background child lifecycle, invalidation
/// barriers, safe-boundary steering, wait settlement, and analytics counting.
pub struct BackgroundSubagentCoordinatorV2 {
    lifecycle: Arc<BackgroundSubagentLifecycleV2>,
    driver: Arc<dyn BackgroundChildDriver>,
    active: Arc<Mutex<HashMap<String, ActiveBackgroundEntry>>>,
    invalidation: Arc<Mutex<InvalidationState>>,
    escalation_registry: Option<Arc<crate::escalation_v2::SubagentEscalationRegistryV2>>,
    /// Verification progress queued synchronously by [`Self::enqueue_verification_progress`]
    /// (TS `void coordinator.recordVerificationProgress(...)` takes its place in the run's
    /// `enqueue` chain at call time): every later write to the run applies it first.
    queued_progress: ProgressQueue,
}

type ProgressQueue = Arc<std::sync::Mutex<HashMap<String, VecDeque<BackgroundVerificationProgress>>>>;

/// Applies the run's queued verification progress in order. The caller holds the run's write turn.
async fn apply_queued_progress(
    lifecycle: &BackgroundSubagentLifecycleV2,
    driver: &Arc<dyn BackgroundChildDriver>,
    queue: &ProgressQueue,
    run_id: &str,
) {
    loop {
        let next = queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(run_id)
            .and_then(VecDeque::pop_front);
        let Some(update) = next else { break };
        if let Ok(updated) = lifecycle.record_verification_progress(run_id, &update).await {
            driver.on_snapshot(&updated.snapshot);
        }
    }
}

impl BackgroundSubagentCoordinatorV2 {
    pub fn new(lifecycle: Arc<BackgroundSubagentLifecycleV2>, driver: Arc<dyn BackgroundChildDriver>) -> Self {
        Self {
            lifecycle,
            driver,
            active: Arc::new(Mutex::new(HashMap::new())),
            invalidation: Arc::new(Mutex::new(InvalidationState::default())),
            queued_progress: Arc::default(),
            escalation_registry: None,
        }
    }

    pub fn with_escalation_registry(
        lifecycle: Arc<BackgroundSubagentLifecycleV2>,
        driver: Arc<dyn BackgroundChildDriver>,
        escalation_registry: Arc<crate::escalation_v2::SubagentEscalationRegistryV2>,
    ) -> Self {
        Self {
            lifecycle,
            driver,
            active: Arc::new(Mutex::new(HashMap::new())),
            invalidation: Arc::new(Mutex::new(InvalidationState::default())),
            queued_progress: Arc::default(),
            escalation_registry: Some(escalation_registry),
        }
    }

    pub async fn active_count(&self) -> usize {
        self.active.lock().await.len()
    }

    pub async fn has_active_runs_for_chat(&self, chat_id: &str) -> bool {
        self.active.lock().await.values().any(|e| e.chat_id == chat_id)
    }

    pub async fn has_run(&self, run_id: &str) -> bool {
        if self.active.lock().await.contains_key(run_id) {
            return true;
        }
        self.lifecycle.get(run_id).await.ok().flatten().is_some()
    }

    async fn stop_active_once(&self, run_id: &str, reason: &str) {
        let mut guard = self.active.lock().await;
        if let Some(entry) = guard.get_mut(run_id)
            && !entry.stopped
        {
            entry.stopped = true;
            if entry.child_created {
                self.driver.stop_child(run_id, reason);
            }
            entry.terminal_notify.notify_waiters();
        }
    }

    pub async fn launch(&self, input: AcceptBackgroundRunInput) -> Result<BackgroundAcceptanceReceipt, String> {
        self.launch_with_manifest(input, BackgroundManifestMetadata::default()).await
    }

    /// `launch` that also records the launch's digest-only manifest metadata (TS `prepared`).
    pub async fn launch_with_manifest(
        &self,
        input: AcceptBackgroundRunInput,
        metadata: BackgroundManifestMetadata,
    ) -> Result<BackgroundAcceptanceReceipt, String> {
        let run_id = input.snapshot.run_id.clone();
        let chat_id = input.snapshot.chat_id.clone();
        let workspace_id = input.snapshot.workspace_id.clone();
        let role = input.snapshot.role;

        let epochs_before = {
            let inv = self.invalidation.lock().await;
            if let Some(msg) = inv.check_active_barrier(&chat_id, &workspace_id) {
                return Err(msg.to_owned());
            }
            inv.snapshot_epochs(&chat_id, &workspace_id)
        };

        {
            let mut active = self.active.lock().await;
            if active.contains_key(&run_id) {
                return Err(format!("Background subagent '{run_id}' is already active."));
            }
            active.insert(
                run_id.clone(),
                ActiveBackgroundEntry {
                    chat_id: chat_id.clone(),
                    workspace_id: workspace_id.clone(),
                    child_created: false,
                    pending_steers: VecDeque::new(),
                    stopped: false,
                    terminal_notify: Arc::new(Notify::new()),
                    write_queue: Arc::new(tokio::sync::Mutex::new(())),
                },
            );
        }

        let receipt = match self.lifecycle.accept_with_manifest(input, metadata).await {
            Ok(r) => r,
            Err(err) => {
                self.active.lock().await.remove(&run_id);
                return Err(err);
            }
        };

        // Check if an invalidation raced and beat durable acceptance.
        if let Some((_, inv_reason)) =
            self.invalidation.lock().await.detect_epoch_invalidation(&chat_id, &workspace_id, epochs_before)
        {
            if let Ok(Some(cur)) = self.lifecycle.get(&run_id).await
                && !cur.snapshot.state.is_terminal()
            {
                let proof = proof_for(&cur, BackgroundManagementAction::Status);
                drop(self.lifecycle.transition(&proof, SubagentRunStateV2::Failed, inv_reason).await);
            }
            self.active.lock().await.remove(&run_id);
            return Err(format!("Cannot launch background subagent: {inv_reason}."));
        }

        let stored = match self.lifecycle.get(&run_id).await {
            Ok(Some(s)) => s,
            Ok(None) => {
                self.active.lock().await.remove(&run_id);
                return Err("Accepted background run disappeared.".to_owned());
            }
            Err(err) => {
                self.active.lock().await.remove(&run_id);
                return Err(err);
            }
        };

        // If a Stop arrived right after accept before child creation, end cleanly without starting.
        if stored.snapshot.state.is_terminal() {
            self.active.lock().await.remove(&run_id);
            return Ok(receipt);
        }

        if let Err(create_err) = self.driver.create_child(&stored) {
            let proof = proof_for(&stored, BackgroundManagementAction::Status);
            let record_res = self.lifecycle.transition(&proof, SubagentRunStateV2::Failed, &create_err).await;
            self.active.lock().await.remove(&run_id);
            return match record_res {
                Ok(_) => Err(create_err),
                Err(record_err) => Err(format!("{create_err} (recording failure: {record_err})")),
            };
        }

        {
            let mut active = self.active.lock().await;
            if let Some(entry) = active.get_mut(&run_id) {
                entry.child_created = true;
            }
        }

        // Re-read status after create_child to detect concurrent stop, invalidation, or store failure.
        let latest = match self.lifecycle.get(&run_id).await {
            Ok(Some(s)) => s,
            Ok(None) => {
                self.stop_active_once(&run_id, "run missing after create").await;
                self.active.lock().await.remove(&run_id);
                return Err("Accepted background run disappeared.".to_owned());
            }
            Err(err) => {
                self.stop_active_once(&run_id, &err).await;
                self.active.lock().await.remove(&run_id);
                return Err(err);
            }
        };

        if let Some((inv_state, inv_reason)) =
            self.invalidation.lock().await.detect_epoch_invalidation(&chat_id, &workspace_id, epochs_before)
        {
            if let Ok(Some(cur)) = self.lifecycle.get(&run_id).await
                && !cur.snapshot.state.is_terminal()
            {
                let proof = proof_for(&cur, BackgroundManagementAction::Status);
                drop(self.lifecycle.transition(&proof, inv_state, inv_reason).await);
            }
            self.stop_active_once(&run_id, inv_reason).await;
            self.active.lock().await.remove(&run_id);
            return Err(format!("Cannot launch background subagent: {inv_reason}."));
        }

        if latest.snapshot.state.is_terminal() {
            self.stop_active_once(&run_id, "stopped by its owner").await;
            self.active.lock().await.remove(&run_id);
            return Ok(receipt);
        }

        // Transition queued -> starting -> running before spawning child.
        let proof = proof_for(&latest, BackgroundManagementAction::Status);
        let starting = match self.lifecycle.transition(&proof, SubagentRunStateV2::Starting, "Starting").await {
            Ok(r) => r,
            Err(err) => {
                // If an owner stop won the CAS, stop child cleanly and resolve launch.
                if let Ok(Some(cur)) = self.lifecycle.get(&run_id).await
                    && cur.snapshot.state == SubagentRunStateV2::Stopped
                {
                    let was_invalidated = self.invalidation.lock().await.detect_epoch_invalidation(
                        &chat_id,
                        &workspace_id,
                        epochs_before,
                    );
                    self.stop_active_once(&run_id, "stopped by its owner").await;
                    self.active.lock().await.remove(&run_id);
                    if let Some((_, inv_reason)) = was_invalidated {
                        return Err(format!("Cannot launch background subagent: {inv_reason}."));
                    }
                    return Ok(receipt);
                }
                self.stop_active_once(&run_id, "stopped before start").await;
                self.active.lock().await.remove(&run_id);
                return Err(err);
            }
        };
        let proof2 = proof_for(&starting, BackgroundManagementAction::Status);
        let running =
            match self.lifecycle.transition(&proof2, SubagentRunStateV2::Running, "Running in the background.").await {
                Ok(r) => r,
                Err(err) => {
                    if let Ok(Some(cur)) = self.lifecycle.get(&run_id).await
                        && cur.snapshot.state == SubagentRunStateV2::Stopped
                    {
                        let was_invalidated = self.invalidation.lock().await.detect_epoch_invalidation(
                            &chat_id,
                            &workspace_id,
                            epochs_before,
                        );
                        self.stop_active_once(&run_id, "stopped by its owner").await;
                        self.active.lock().await.remove(&run_id);
                        if let Some((_, inv_reason)) = was_invalidated {
                            return Err(format!("Cannot launch background subagent: {inv_reason}."));
                        }
                        return Ok(receipt);
                    }
                    self.stop_active_once(&run_id, "stopped before running").await;
                    self.active.lock().await.remove(&run_id);
                    return Err(err);
                }
            };

        // Final invalidation check right before firing analytics & spawning child.
        if let Some((inv_state, inv_reason)) =
            self.invalidation.lock().await.detect_epoch_invalidation(&chat_id, &workspace_id, epochs_before)
        {
            if let Ok(Some(cur)) = self.lifecycle.get(&run_id).await
                && !cur.snapshot.state.is_terminal()
            {
                let p = proof_for(&cur, BackgroundManagementAction::Status);
                drop(self.lifecycle.transition(&p, inv_state, inv_reason).await);
            }
            self.stop_active_once(&run_id, inv_reason).await;
            self.active.lock().await.remove(&run_id);
            return Err(format!("Cannot launch background subagent: {inv_reason}."));
        }

        self.driver.on_launched_analytics(role);
        let full_task = self.lifecycle.full_task(&run_id).await.unwrap_or_else(|| running.manifest.task.clone());

        let lifecycle = self.lifecycle.clone();
        let driver = self.driver.clone();
        let active = self.active.clone();
        let queued_progress = Arc::clone(&self.queued_progress);
        let rid = run_id.clone();

        let sb_active = active.clone();
        let sb_driver = driver.clone();
        let sb_rid = run_id.clone();
        let safe_boundary: Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync> = Arc::new(move || {
            let sb_active = sb_active.clone();
            let sb_driver = sb_driver.clone();
            let sb_rid = sb_rid.clone();
            Box::pin(async move {
                let steers: Vec<String> = {
                    let mut guard = sb_active.lock().await;
                    guard.get_mut(&sb_rid).map(|e| e.pending_steers.drain(..).collect()).unwrap_or_default()
                };
                for instruction in steers {
                    sb_driver.deliver_steer(&sb_rid, &instruction);
                }
            })
        });

        tokio::spawn(async move {
            let completion = driver
                .start_child(running, full_task, safe_boundary)
                .await
                .unwrap_or_else(|err| BackgroundChildCompletion::new(SubagentRunStateV2::Failed, Some(err)));
            let worktree_summary = driver.take_worktree_summary(&rid);
            let turn = active_write_turn(&active, &rid).await;
            apply_queued_progress(&lifecycle, &driver, &queued_progress, &rid).await;
            queued_progress.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&rid);
            if let Ok(Some(latest)) = lifecycle.get(&rid).await
                && !latest.snapshot.state.is_terminal()
            {
                let p = proof_for(&latest, BackgroundManagementAction::Status);
                if let Ok(finalized) = lifecycle.complete_with_outcome(&p, &completion, worktree_summary).await {
                    driver.on_terminal(&finalized);
                }
            }
            drop(turn);
            let notify = {
                let mut guard = active.lock().await;
                guard.remove(&rid).map(|e| e.terminal_notify)
            };
            if let Some(n) = notify {
                n.notify_waiters();
            }
        });

        Ok(receipt)
    }

    /// TS coordinator `recordVerificationProgress`: updates an active run and publishes its
    /// snapshot; `None` once the run is no longer active.
    pub async fn record_verification_progress(
        &self,
        run_id: &str,
        update: &BackgroundVerificationProgress,
    ) -> Option<BackgroundSubagentRunV2> {
        let _turn = active_write_turn(&self.active, run_id).await?;
        apply_queued_progress(&self.lifecycle, &self.driver, &self.queued_progress, run_id).await;
        let updated = self.lifecycle.record_verification_progress(run_id, update).await.ok()?;
        self.driver.on_snapshot(&updated.snapshot);
        Some(updated)
    }

    pub async fn update_progress_activity(
        &self,
        run_id: &str,
        activity: &str,
    ) -> Result<BackgroundSubagentRunV2, String> {
        let _turn = active_write_turn(&self.active, run_id).await;
        let updated = self.lifecycle.update_progress_activity(run_id, activity).await?;
        self.driver.on_snapshot(&updated.snapshot);
        Ok(updated)
    }

    /// TS `void coordinator.recordVerificationProgress(runId, update)` from a synchronous gate
    /// callback: the update takes its place in the run's write order now and is applied before
    /// any later write (needs-attention, resume, completion) or by
    /// [`Self::flush_verification_progress`].
    pub fn enqueue_verification_progress(&self, run_id: &str, update: BackgroundVerificationProgress) {
        self.queued_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(run_id.to_owned())
            .or_default()
            .push_back(update);
    }

    /// Applies the run's queued verification progress (while it is active).
    pub async fn flush_verification_progress(&self, run_id: &str) {
        let Some(_turn) = active_write_turn(&self.active, run_id).await else {
            self.queued_progress.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(run_id);
            return;
        };
        apply_queued_progress(&self.lifecycle, &self.driver, &self.queued_progress, run_id).await;
    }

    pub async fn mark_needs_attention(&self, run_id: &str, reason: &str) -> Result<BackgroundSubagentRunV2, String> {
        let _turn = active_write_turn(&self.active, run_id).await;
        apply_queued_progress(&self.lifecycle, &self.driver, &self.queued_progress, run_id).await;
        let current = self.lifecycle.get(run_id).await?.ok_or_else(|| "Background run not found.".to_owned())?;
        let p = proof_for(&current, BackgroundManagementAction::Status);
        let updated = self.lifecycle.transition(&p, SubagentRunStateV2::NeedsAttention, reason).await?;
        self.driver.on_needs_attention(&updated);
        self.driver.on_snapshot(&updated.snapshot);
        Ok(updated)
    }

    pub async fn resume_from_needs_attention(&self, run_id: &str) -> Result<BackgroundSubagentRunV2, String> {
        let _turn = active_write_turn(&self.active, run_id).await;
        apply_queued_progress(&self.lifecycle, &self.driver, &self.queued_progress, run_id).await;
        let current = self.lifecycle.get(run_id).await?.ok_or_else(|| "Background run not found.".to_owned())?;
        let p = proof_for(&current, BackgroundManagementAction::Status);
        let updated = self.lifecycle.transition(&p, SubagentRunStateV2::Running, "Running in the background.").await?;
        self.driver.on_snapshot(&updated.snapshot);
        Ok(updated)
    }

    pub async fn manage(&self, req: &BackgroundManagementRequest) -> Result<BackgroundSubagentRunV2, String> {
        match req.action {
            BackgroundManagementAction::Steer => {
                // If an escalation registry has a pending need_decision for this run, parent steer resolves it directly
                // even before the snapshot finishes transitioning from running -> needs_attention.
                if let Some(ref esc) = self.escalation_registry
                    && let Some(ref instr) = req.instruction
                    && let Some(_) = esc.answer_via_parent_steer(&req.chat_id, &req.workspace_id, &req.run_id, instr)?
                {
                    return self
                        .lifecycle
                        .get(&req.run_id)
                        .await?
                        .ok_or_else(|| "Background run not found.".to_owned());
                }
                let turn = active_write_turn(&self.active, &req.run_id).await;
                let updated = self.lifecycle.manage(req).await;
                drop(turn);
                let updated = updated?;
                if let Some(instr) = updated.steering.last().map(|s| s.instruction.clone()) {
                    let mut guard = self.active.lock().await;
                    if let Some(entry) = guard.get_mut(&req.run_id) {
                        entry.pending_steers.push_back(instr);
                    }
                }
                Ok(updated)
            }
            BackgroundManagementAction::Stop => {
                let turn = active_write_turn(&self.active, &req.run_id).await;
                let updated = self.lifecycle.manage(req).await;
                drop(turn);
                let updated = updated?;
                self.stop_active_once(&req.run_id, "stopped by its owner").await;
                Ok(updated)
            }
            BackgroundManagementAction::Wait => {
                let turn = active_write_turn(&self.active, &req.run_id).await;
                let updated = self.lifecycle.manage(req).await;
                drop(turn);
                let updated = updated?;
                if updated.snapshot.state.is_terminal() {
                    return Ok(updated);
                }
                let notify = self.active.lock().await.get(&req.run_id).map(|e| e.terminal_notify.clone());
                if let Some(n) = notify {
                    drop(
                        tokio::time::timeout(
                            std::time::Duration::from_millis(req.timeout_ms.unwrap_or(100)),
                            n.notified(),
                        )
                        .await,
                    );
                }
                self.lifecycle.get(&req.run_id).await?.ok_or_else(|| "Background run not found.".to_owned())
            }
            BackgroundManagementAction::Status => self.lifecycle.manage(req).await,
        }
    }

    async fn stop_matching_active<P>(&self, predicate: P, reason: &str)
    where
        P: Fn(&ActiveBackgroundEntry) -> bool,
    {
        let mut guard = self.active.lock().await;
        for (rid, entry) in guard.iter_mut() {
            if predicate(entry) && !entry.stopped {
                entry.stopped = true;
                if entry.child_created {
                    self.driver.stop_child(rid, reason);
                }
                entry.terminal_notify.notify_waiters();
            }
        }
    }

    pub async fn chat_deleted(&self, chat_id: &str) -> Result<usize, String> {
        {
            let mut inv = self.invalidation.lock().await;
            *inv.blocked_chats.entry(chat_id.to_owned()).or_insert(0) += 1;
            *inv.chat_epochs.entry(chat_id.to_owned()).or_insert(0) += 1;
        }
        let res = async {
            let mut total = self.lifecycle.chat_deleted(chat_id).await?;
            self.stop_matching_active(|e| e.chat_id == chat_id, "chat was deleted").await;
            total += self.lifecycle.chat_deleted(chat_id).await?;
            self.stop_matching_active(|e| e.chat_id == chat_id, "chat was deleted").await;
            Ok::<usize, String>(total)
        }
        .await;
        {
            let mut inv = self.invalidation.lock().await;
            if let Some(c) = inv.blocked_chats.get_mut(chat_id) {
                *c = c.saturating_sub(1);
                if *c == 0 {
                    inv.blocked_chats.remove(chat_id);
                }
            }
        }
        res
    }

    pub async fn workspace_revoked(&self, workspace_id: &str) -> Result<usize, String> {
        {
            let mut inv = self.invalidation.lock().await;
            *inv.blocked_workspaces.entry(workspace_id.to_owned()).or_insert(0) += 1;
            *inv.workspace_epochs.entry(workspace_id.to_owned()).or_insert(0) += 1;
        }
        let res = async {
            let mut total = self.lifecycle.workspace_revoked(workspace_id).await?;
            self.stop_matching_active(|e| e.workspace_id == workspace_id, "workspace access was revoked").await;
            total += self.lifecycle.workspace_revoked(workspace_id).await?;
            self.stop_matching_active(|e| e.workspace_id == workspace_id, "workspace access was revoked").await;
            Ok::<usize, String>(total)
        }
        .await;
        {
            let mut inv = self.invalidation.lock().await;
            if let Some(c) = inv.blocked_workspaces.get_mut(workspace_id) {
                *c = c.saturating_sub(1);
                if *c == 0 {
                    inv.blocked_workspaces.remove(workspace_id);
                }
            }
        }
        res
    }

    pub async fn reconcile_startup(&self) -> Result<usize, String> {
        {
            let mut inv = self.invalidation.lock().await;
            inv.reconciling_startup += 1;
            inv.startup_epoch += 1;
        }
        let res = async {
            let mut total = self.lifecycle.reconcile_startup().await?;
            self.stop_matching_active(|_| true, "interrupted at startup").await;
            total += self.lifecycle.reconcile_startup().await?;
            self.stop_matching_active(|_| true, "interrupted at startup").await;
            Ok::<usize, String>(total)
        }
        .await;
        {
            let mut inv = self.invalidation.lock().await;
            inv.reconciling_startup = inv.reconciling_startup.saturating_sub(1);
        }
        res
    }

    pub async fn shutdown(&self) -> Result<usize, String> {
        {
            let mut inv = self.invalidation.lock().await;
            inv.shutting_down = true;
            inv.shutdown_epoch += 1;
        }
        let mut total = self.lifecycle.shutdown().await?;
        self.stop_matching_active(|_| true, "shutting down").await;
        total += self.lifecycle.shutdown().await?;
        self.stop_matching_active(|_| true, "shutting down").await;
        Ok(total)
    }

    pub async fn shutdown_bounded(&self, grace_ms: u64) -> bool {
        let dur = std::time::Duration::from_millis(grace_ms);
        let Ok(Ok(_)) = tokio::time::timeout(dur, self.shutdown()).await else {
            return false;
        };
        self.wait_for_idle(grace_ms).await
    }

    pub async fn wait_for_idle(&self, timeout_ms: u64) -> bool {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        loop {
            if self.active.lock().await.is_empty() {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }
}

/// The `{ version: 2, action: "status", ... }` ownership proof for `run` at its current revision.
pub fn background_status_proof(run: &BackgroundSubagentRunV2) -> BackgroundManagementRequest {
    proof_for(run, BackgroundManagementAction::Status)
}

fn proof_for(run: &BackgroundSubagentRunV2, action: BackgroundManagementAction) -> BackgroundManagementRequest {
    BackgroundManagementRequest {
        action,
        run_id: run.snapshot.run_id.clone(),
        chat_id: run.manifest.authority.chat_id.clone(),
        workspace_id: run.manifest.authority.workspace_id.clone(),
        owner_document_id: None,
        authority_revision: run.manifest.authority.authority_revision,
        expected_revision: run.snapshot.revision,
        timeout_ms: None,
        instruction: None,
    }
}

impl BackgroundControlBridge for BackgroundSubagentCoordinatorV2 {
    fn has_run<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async move { self.has_run(run_id).await })
    }

    fn tracked_run<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Option<TrackedSubagentRunInfo>> {
        Box::pin(async move {
            let run = self.lifecycle.get(run_id).await.ok().flatten()?;
            Some(TrackedSubagentRunInfo {
                chat_id: run.snapshot.chat_id,
                workspace_id: run.snapshot.workspace_id,
                generation_id: run.snapshot.generation_id,
                terminal: run.snapshot.state.is_terminal(),
                execution: SubagentExecutionModeV2::Background,
            })
        })
    }

    fn execute_for_chat<'a>(
        &'a self,
        scope: &'a SubagentControlChatScope,
        request: &'a SubagentManagementRequestV2,
    ) -> BoxFuture<'a, Result<SubagentControlResultV2, String>> {
        Box::pin(async move {
            let run_id = match request {
                SubagentManagementRequestV2::Status { run_id, .. }
                | SubagentManagementRequestV2::Stop { run_id, .. }
                | SubagentManagementRequestV2::Wait { run_id, .. }
                | SubagentManagementRequestV2::Steer { run_id, .. }
                | SubagentManagementRequestV2::Retry { run_id, .. }
                | SubagentManagementRequestV2::Detach { run_id, .. }
                | SubagentManagementRequestV2::Resume { run_id, .. }
                | SubagentManagementRequestV2::DiscardWorktree { run_id, .. } => run_id.as_str(),
                SubagentManagementRequestV2::ResumeWorkflow { workflow_id, .. } => workflow_id.as_str(),
            };
            let mut last_err = String::new();
            for _attempt in 0..8 {
                let run = self.lifecycle.get(run_id).await?.ok_or_else(|| "Background run not found.".to_owned())?;
                if run.snapshot.chat_id != scope.chat_id || run.snapshot.workspace_id != scope.workspace_id {
                    return Err("Background run ownership does not match this chat or workspace.".to_owned());
                }
                let res = match request {
                    SubagentManagementRequestV2::Status { .. } => {
                        Ok(SubagentControlResultV2::Status { snapshot: Box::new(run.snapshot) })
                    }
                    SubagentManagementRequestV2::Stop { .. } => {
                        let was_terminal = run.snapshot.state.is_terminal();
                        let req = proof_for(&run, BackgroundManagementAction::Stop);
                        self.manage(&req).await.map(|next| SubagentControlResultV2::Stop {
                            changed: !was_terminal,
                            snapshot: Box::new(next.snapshot),
                        })
                    }
                    SubagentManagementRequestV2::Wait { timeout_ms, .. } => {
                        let mut req = proof_for(&run, BackgroundManagementAction::Wait);
                        req.timeout_ms = Some(*timeout_ms);
                        self.manage(&req).await.map(|next| SubagentControlResultV2::Wait {
                            settled: next.snapshot.state.is_terminal(),
                            snapshot: Box::new(next.snapshot),
                        })
                    }
                    SubagentManagementRequestV2::Steer { instruction, .. } => {
                        let mut req = proof_for(&run, BackgroundManagementAction::Steer);
                        req.instruction = Some(instruction.clone());
                        self.manage(&req).await.map(|next| SubagentControlResultV2::Steer {
                            accepted: true,
                            snapshot: Box::new(next.snapshot),
                        })
                    }
                    SubagentManagementRequestV2::Retry { .. }
                    | SubagentManagementRequestV2::Detach { .. }
                    | SubagentManagementRequestV2::Resume { .. }
                    | SubagentManagementRequestV2::DiscardWorktree { .. }
                    | SubagentManagementRequestV2::ResumeWorkflow { .. } => {
                        return Err("Background retry/resume/detach must go through the background bridge.".to_owned());
                    }
                };
                match res {
                    Ok(v) => return Ok(v),
                    Err(e) if e.contains("revision changed concurrently") || e.contains("ownership or revision") => {
                        last_err = e;
                        tokio::task::yield_now().await;
                    }
                    Err(e) => return Err(e),
                }
            }
            Err(last_err)
        })
    }

    fn stop_for_chat<'a>(
        &'a self,
        scope: &'a SubagentControlChatScope,
        run_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<(bool, SubagentRunSnapshotV2)>, String>> {
        Box::pin(async move {
            let Some(run) = self.lifecycle.get(run_id).await? else {
                return Ok(None);
            };
            if run.snapshot.chat_id != scope.chat_id || run.snapshot.workspace_id != scope.workspace_id {
                return Ok(None);
            }
            let was_terminal = run.snapshot.state.is_terminal();
            let req = proof_for(&run, BackgroundManagementAction::Stop);
            let next = self.manage(&req).await?;
            Ok(Some((!was_terminal, next.snapshot)))
        })
    }
}

/// Safe fence chosen so it is strictly longer than any run of backticks inside `body`.
pub fn safe_markdown_fence(body: &str) -> String {
    let mut max_run = 2usize;
    let mut current = 0usize;
    for b in body.bytes() {
        if b == b'`' {
            current += 1;
            max_run = max_run.max(current);
        } else {
            current = 0;
        }
    }
    "`".repeat(max_run + 1)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentNoticePayload {
    pub chat_id: String,
    pub group_id: String,
    pub wake: bool,
    /// TS `buildSubagentNoticeCard(...).tone`: `failure` | `success` | `info`.
    pub tone: String,
    pub outside: bool,
    pub text: String,
    pub run_ids: Vec<String>,
    /// TS `buildSubagentNoticeCard(...).title`.
    #[serde(default)]
    pub title: String,
    /// TS `buildSubagentNoticeCard(...).summary`.
    #[serde(default)]
    pub summary: String,
}

/// TS `statePhrase`.
fn notice_state_phrase(state: SubagentRunStateV2) -> &'static str {
    match state {
        SubagentRunStateV2::Completed => "finished",
        SubagentRunStateV2::Failed => "failed",
        SubagentRunStateV2::TimedOut => "timed out",
        SubagentRunStateV2::Interrupted => "was interrupted",
        SubagentRunStateV2::Stopped => "was stopped",
        _ => "ended",
    }
}

/// TS `safeLabel`.
fn notice_safe_label(run: &BackgroundSubagentRunV2) -> String {
    let sanitized = crate::safe_text::sanitize_subagent_snapshot_text(&run.snapshot.label);
    let mut out = String::with_capacity(sanitized.len());
    let mut in_break = false;
    for ch in sanitized.chars() {
        if ch == '\r' || ch == '\n' {
            if !in_break {
                out.push(' ');
            }
            in_break = true;
        } else {
            in_break = false;
            out.push(ch);
        }
    }
    let label = out.trim().to_owned();
    if label.is_empty() { run.snapshot.role.as_str().to_owned() } else { label }
}

fn wire_name<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(name)) => name,
        _ => String::new(),
    }
}

fn run_has_external_capabilities(run: &BackgroundSubagentRunV2) -> bool {
    let caps = &run.manifest.authority.capabilities;
    caps.web || !caps.mcp.is_empty()
}

/// TS `buildSubagentNoticeText(groupId, owed, stillRunning)`: the model-facing notice, byte for
/// byte.
pub fn build_subagent_notice_text(
    group_id: &str,
    owed: &[BackgroundSubagentRunV2],
    still_running: &[BackgroundSubagentRunV2],
) -> String {
    let mut parts: Vec<String> = vec![if owed.len() == 1 {
        format!("A background helper in group {group_id} has ended.")
    } else {
        format!("{} background helpers in group {group_id} have ended.", owed.len())
    }];
    for run in owed {
        let label = notice_safe_label(run);
        let mut header = vec![format!(
            "Helper \u{201C}{label}\u{201D} (runId: {}, role: {}) {}.",
            run.snapshot.run_id,
            run.snapshot.role.as_str(),
            notice_state_phrase(run.snapshot.state)
        )];
        if let Some(status) = run.structured_output_status {
            header.push(format!("Structured output: {}.", wire_name(&status)));
        }
        if let Some(status) = run.acceptance_status {
            header.push(format!("Acceptance: {}.", wire_name(&status)));
        }
        if let Some(wt) = run.snapshot.worktree_summary.as_ref() {
            let mut details = vec![
                format!("branch={}", wt.branch),
                format!("disposition={}", wire_name(&wt.disposition)),
                format!("changedFiles={}", wt.changed_file_count),
                format!("aheadCommits={}", wt.ahead_commit_count),
            ];
            if let Some(stat) = wt.stat_line.as_deref().filter(|s| !s.is_empty()) {
                details.push(format!("stat={stat}"));
            }
            header.push(format!("Worktree: {}.", details.join(", ")));
            if !wt.changed_files.is_empty() {
                header.push(format!(
                    "Changed paths: {}{}.",
                    wt.changed_files.join(", "),
                    if wt.truncated == Some(true) { " (truncated)" } else { "" }
                ));
            }
        }
        parts.push(header.join("\n"));
        let raw_report = run
            .terminal_report
            .as_deref()
            .or(run.snapshot.terminal_markdown.as_deref())
            .or(run.snapshot.error.as_deref())
            .or(run.snapshot.activity.as_deref());
        if let Some(raw) = raw_report {
            let sanitized = crate::safe_text::sanitize_subagent_snapshot_text(raw).trim().to_owned();
            if !sanitized.is_empty() {
                let (clipped, truncated) = truncate_chars(&sanitized, MAX_SUBAGENT_NOTICE_REPORT_CHARS);
                let cut = truncated || run.report_truncated == Some(true);
                parts.push(aiden_shared::follow_through::fence_as_data(
                    &format!(
                        "Report from \u{201C}{label}\u{201D}{}",
                        if cut { " (truncated; use subagent status for details)" } else { "" }
                    ),
                    &clipped,
                ));
            }
        }
    }
    if !still_running.is_empty() {
        let names = still_running
            .iter()
            .map(|run| {
                format!(
                    "\u{201C}{}\u{201D} (runId: {}, state: {})",
                    notice_safe_label(run),
                    run.snapshot.run_id,
                    wire_name(&run.snapshot.state)
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(format!(
            "Still running in group {group_id}: {names}. Their reports will arrive in later notices; do not poll in a loop."
        ));
    }
    parts.push(
        "Reconcile these results and continue your response to the user, or use subagent status/stop/steer if follow-up is needed."
            .to_owned(),
    );
    parts.join("\n\n")
}

/// TS `buildSubagentNoticeCard(owed, stillRunning)`: `(tone, title, summary, outside)`.
pub fn build_subagent_notice_card(
    owed: &[BackgroundSubagentRunV2],
    still_running: &[BackgroundSubagentRunV2],
) -> (String, String, String, bool) {
    let troubled = owed.iter().any(|r| {
        matches!(
            r.snapshot.state,
            SubagentRunStateV2::Failed | SubagentRunStateV2::TimedOut | SubagentRunStateV2::Interrupted
        )
    });
    let all_completed = owed.iter().all(|r| r.snapshot.state == SubagentRunStateV2::Completed);
    let tone = if troubled {
        "failure"
    } else if all_completed {
        "success"
    } else {
        "info"
    };
    let title = match owed {
        [only] => format!("\u{201C}{}\u{201D} {}", notice_safe_label(only), notice_state_phrase(only.snapshot.state)),
        _ => format!("{} background helpers {}", owed.len(), if troubled { "ended" } else { "finished" }),
    };
    let mut summary_parts = Vec::new();
    match owed {
        [only] => {
            if let Some(wt) = only.snapshot.worktree_summary.as_ref() {
                let disposition = wire_name(&wt.disposition);
                if disposition == "retained_dirty" || disposition == "retained_commits" {
                    summary_parts.push(format!(
                        "{} ({} changed, {} ahead)",
                        wt.branch, wt.changed_file_count, wt.ahead_commit_count
                    ));
                }
            }
        }
        _ => summary_parts.push(
            owed.iter()
                .map(|r| format!("{}: {}", notice_safe_label(r), notice_state_phrase(r.snapshot.state)))
                .collect::<Vec<_>>()
                .join(" \u{00B7} "),
        ),
    }
    if !still_running.is_empty() {
        summary_parts.push(format!(
            "{} sibling {} still running",
            still_running.len(),
            if still_running.len() == 1 { "helper" } else { "helpers" }
        ));
    }
    let outside = owed.iter().any(run_has_external_capabilities);
    (tone.to_owned(), title, summary_parts.join(" \u{00B7} "), outside)
}

/// The notice for one `(chatId, groupId)`: TS `buildSubagentNoticeText` + `buildSubagentNoticeCard`.
pub fn build_subagent_notice_payload(
    chat_id: &str,
    group_id: &str,
    delivered_runs: &[BackgroundSubagentRunV2],
    still_running: &[BackgroundSubagentRunV2],
    wake: bool,
) -> SubagentNoticePayload {
    let (tone, title, summary, outside) = build_subagent_notice_card(delivered_runs, still_running);
    SubagentNoticePayload {
        chat_id: chat_id.to_owned(),
        group_id: group_id.to_owned(),
        wake,
        tone,
        outside,
        text: build_subagent_notice_text(group_id, delivered_runs, still_running),
        run_ids: delivered_runs.iter().map(|r| r.snapshot.run_id.clone()).collect(),
        title,
        summary,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticePostOutcome {
    Woke,
    Recorded,
    Dropped,
}

pub trait NoticePoster: Send + Sync {
    fn post<'a>(&'a self, payload: SubagentNoticePayload) -> BoxFuture<'a, NoticePostOutcome>;
}

/// `BackgroundSubagentNotices`: coalesces per `(chatId, groupId)`, handles `quietChat` /
/// `resumeChat` / `chatDeleted` / `markConsumedByWait`, and marks `noticeDelivered` via CAS.
pub struct BackgroundSubagentNotices {
    lifecycle: Arc<BackgroundSubagentLifecycleV2>,
    poster: Arc<dyn NoticePoster>,
    pending_groups: Mutex<HashSet<(String, String)>>,
    quiet_chats: Mutex<HashSet<String>>,
    deleted_chats: Mutex<HashSet<String>>,
}

impl BackgroundSubagentNotices {
    pub fn new(lifecycle: Arc<BackgroundSubagentLifecycleV2>, poster: Arc<dyn NoticePoster>) -> Self {
        Self {
            lifecycle,
            poster,
            pending_groups: Mutex::new(HashSet::new()),
            quiet_chats: Mutex::new(HashSet::new()),
            deleted_chats: Mutex::new(HashSet::new()),
        }
    }

    /// TS `onTerminal(run)`: records the run's group as owed. Returns `true` when the group was
    /// not pending yet, so the caller starts its [`SUBAGENT_NOTICE_COALESCE_MS`] timer (TS
    /// `setTimer(() => flushGroup(chatId, groupId), SUBAGENT_NOTICE_COALESCE_MS)`).
    pub async fn on_terminal(&self, run: &BackgroundSubagentRunV2) -> bool {
        if self.deleted_chats.lock().await.contains(&run.snapshot.chat_id) || run.notice_delivered == Some(true) {
            return false;
        }
        let gid = run.group_id.clone().unwrap_or_else(|| run.snapshot.group_id.clone());
        self.pending_groups.lock().await.insert((run.snapshot.chat_id.clone(), gid))
    }

    pub async fn pending_group_count(&self) -> usize {
        self.pending_groups.lock().await.len()
    }

    pub async fn quiet_chat(&self, chat_id: &str) {
        self.quiet_chats.lock().await.insert(chat_id.to_owned());
    }

    /// TS `postEscalationNotice`: a background helper's `need_decision` posts an info notice to
    /// its parent chat (waking it unless the chat is quiet). `None` once the chat is deleted.
    pub async fn post_escalation_notice(
        &self,
        chat_id: &str,
        run_id: &str,
        notice: crate::escalation_v2::ParentEscalationNotice,
    ) -> Option<NoticePostOutcome> {
        if self.deleted_chats.lock().await.contains(chat_id) {
            return None;
        }
        let wake = !self.quiet_chats.lock().await.contains(chat_id);
        Some(
            self.poster
                .post(SubagentNoticePayload {
                    chat_id: chat_id.to_owned(),
                    group_id: String::new(),
                    wake,
                    tone: "info".to_owned(),
                    outside: notice.outside,
                    text: notice.detail,
                    run_ids: vec![run_id.to_owned()],
                    title: notice.title,
                    summary: notice.summary,
                })
                .await,
        )
    }

    pub async fn resume_chat(&self, chat_id: &str) {
        self.quiet_chats.lock().await.remove(chat_id);
    }

    pub async fn is_quiet(&self, chat_id: &str) -> bool {
        self.quiet_chats.lock().await.contains(chat_id)
    }

    pub async fn chat_deleted(&self, chat_id: &str) {
        self.deleted_chats.lock().await.insert(chat_id.to_owned());
        self.pending_groups.lock().await.retain(|(cid, _)| cid != chat_id);
    }

    pub async fn mark_consumed_by_wait(&self, scope: &SubagentControlChatScope, run_id: &str) -> Result<bool, String> {
        let Some(run) = self.lifecycle.get(run_id).await? else {
            return Ok(false);
        };
        if run.snapshot.chat_id != scope.chat_id || run.snapshot.workspace_id != scope.workspace_id {
            return Ok(false);
        }
        let req = proof_for(&run, BackgroundManagementAction::Status);
        let (changed, _) = self.lifecycle.mark_notice_delivered(&req).await?;
        Ok(changed)
    }

    pub async fn flush_group(&self, chat_id: &str, group_id: &str) -> Result<Option<NoticePostOutcome>, String> {
        self.flush_group_inner(chat_id, group_id, None).await
    }

    async fn flush_group_inner(
        &self,
        chat_id: &str,
        group_id: &str,
        force_wake: Option<bool>,
    ) -> Result<Option<NoticePostOutcome>, String> {
        self.pending_groups.lock().await.remove(&(chat_id.to_owned(), group_id.to_owned()));
        if self.deleted_chats.lock().await.contains(chat_id) {
            return Ok(None);
        }
        let all_runs = self.lifecycle.list().await?;
        let mut group_runs: Vec<BackgroundSubagentRunV2> = all_runs
            .into_iter()
            .filter(|r| {
                r.snapshot.chat_id == chat_id && r.group_id.as_deref().unwrap_or(&r.snapshot.group_id) == group_id
            })
            .collect();
        group_runs.sort_by_key(|r| r.snapshot.started_at);

        let delivered: Vec<BackgroundSubagentRunV2> = group_runs
            .iter()
            .filter(|r| r.snapshot.state.is_terminal() && r.notice_delivered != Some(true))
            .cloned()
            .collect();
        if delivered.is_empty() {
            return Ok(None);
        }
        let still_running: Vec<BackgroundSubagentRunV2> =
            group_runs.iter().filter(|r| !r.snapshot.state.is_terminal()).cloned().collect();

        let all_stopped = delivered.iter().all(|r| r.snapshot.state == SubagentRunStateV2::Stopped);
        let wake = force_wake.unwrap_or(!self.is_quiet(chat_id).await && !all_stopped);
        let payload = build_subagent_notice_payload(chat_id, group_id, &delivered, &still_running, wake);
        let outcome = self.poster.post(payload).await;
        if outcome != NoticePostOutcome::Dropped {
            for r in &delivered {
                let req = proof_for(r, BackgroundManagementAction::Status);
                drop(self.lifecycle.mark_notice_delivered(&req).await);
            }
        }
        Ok(Some(outcome))
    }

    /// Startup recovery: delivers all undelivered terminal runs with `wake: false`.
    pub async fn recover_undelivered(&self) -> Result<usize, String> {
        let all_runs = self.lifecycle.list().await?;
        let mut groups: HashSet<(String, String)> = HashSet::new();
        for r in all_runs {
            if r.snapshot.state.is_terminal() && r.notice_delivered != Some(true) {
                let gid = r.group_id.clone().unwrap_or_else(|| r.snapshot.group_id.clone());
                groups.insert((r.snapshot.chat_id, gid));
            }
        }
        let mut posted = 0usize;
        for (chat_id, group_id) in groups {
            if let Some(outcome) = self.flush_group_inner(&chat_id, &group_id, Some(false)).await?
                && outcome != NoticePostOutcome::Dropped
            {
                posted += 1;
            }
        }
        Ok(posted)
    }
}

/// TS `MAX_RETAINED_OUTPUT_SCHEMAS`.
pub const MAX_RETAINED_OUTPUT_SCHEMAS: usize = 128;

struct RetainedRunValue<T> {
    run_id: String,
    chat_id: String,
    workspace_id: String,
    value: T,
}

/// TS `outputSchemasByRunId` / `acceptanceSpecsByRunId` with their `remember…` / `get…ForRun`: what
/// launched background runs were asked for that the run store keeps only as a digest, scoped to the
/// launching chat and workspace and capped at [`MAX_RETAINED_OUTPUT_SCHEMAS`], oldest first. A
/// restart forgets them, so retry/resume of such a run then fails closed.
pub struct BackgroundRunMemory<T> {
    entries: std::sync::Mutex<std::collections::VecDeque<RetainedRunValue<T>>>,
}

/// The output schemas of launched background runs.
pub type BackgroundOutputSchemaMemory = BackgroundRunMemory<serde_json::Value>;
/// The acceptance policy digests of launched background runs, with the asked spec (none when the
/// policy is the role's own).
pub type BackgroundAcceptanceMemory = BackgroundRunMemory<(String, Option<serde_json::Value>)>;

impl<T> Default for BackgroundRunMemory<T> {
    fn default() -> Self {
        Self { entries: std::sync::Mutex::default() }
    }
}

impl<T: Clone> BackgroundRunMemory<T> {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, std::collections::VecDeque<RetainedRunValue<T>>> {
        self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// TS `rememberOutputSchema` (re-remembering moves the run to the newest slot).
    pub fn remember(&self, run_id: &str, chat_id: &str, workspace_id: &str, value: T) {
        let mut entries = self.lock();
        entries.retain(|entry| entry.run_id != run_id);
        entries.push_back(RetainedRunValue {
            run_id: run_id.to_owned(),
            chat_id: chat_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            value,
        });
        while entries.len() > MAX_RETAINED_OUTPUT_SCHEMAS {
            entries.pop_front();
        }
    }

    /// TS `outputSchemasByRunId.delete(runId)` (a launch that failed).
    pub fn forget(&self, run_id: &str) {
        self.lock().retain(|entry| entry.run_id != run_id);
    }

    /// TS chat deletion: forgets everything the chat launched.
    pub fn forget_chat(&self, chat_id: &str) {
        self.lock().retain(|entry| entry.chat_id != chat_id);
    }

    /// TS workspace deletion: forgets everything launched in the workspace.
    pub fn forget_workspace(&self, workspace_id: &str) {
        self.lock().retain(|entry| entry.workspace_id != workspace_id);
    }

    /// TS `getOutputSchemaForRun(runId, { chatId, workspaceId })`: only the launching chat and
    /// workspace get the value back.
    pub fn get(&self, run_id: &str, chat_id: &str, workspace_id: &str) -> Option<T> {
        if ![run_id, chat_id, workspace_id].iter().all(|id| crate::safe_text::is_safe_subagent_identifier(id)) {
            return None;
        }
        self.lock()
            .iter()
            .find(|entry| entry.run_id == run_id && entry.chat_id == chat_id && entry.workspace_id == workspace_id)
            .map(|entry| entry.value.clone())
    }
}
