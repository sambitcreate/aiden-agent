//! Subagent child runtime registry, runner, report-budget reservation, summary truncation,
//! and production child tool assembly (1:1 port of `child-agent-runtime.ts`,
//! `subagent-child-runner.ts`, and `subagent-tool-assembly.ts`).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_agent_core::AgentToolResult;
use aiden_core::{Clock, SystemClock};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::authority_v2::{SubagentAuthorityV2, SubagentMcpToolScopeV2};
use crate::contracts::{MAX_SUBAGENT_SUMMARY_CHARS, SubagentTaskRequest, SubagentTaskResult, SubagentTaskStatus};
use crate::network_budget_v2::SubagentNetworkBudgetV2;
use crate::safe_text::{sanitize_partial_findings_for_parent, sanitize_subagent_text};
use crate::wire::SubagentExecutionModeV2;

pub const DEFAULT_MAX_APP_SUBAGENT_CHILDREN: usize = 32;
pub const MAX_SUBAGENT_GUIDANCE_CHARS: usize = 8_000;
const SUMMARY_TRUNCATION_MARKER: &str = "\n\n… [middle of child summary truncated] …\n\n";
const SUMMARY_HEAD_CHARS: usize = 2_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectedCompletedSummary {
    pub summary: String,
    pub summary_truncated: bool,
}

/// `projectSubagentCompletedSummary`: preserves literal text when within `MAX_SUBAGENT_SUMMARY_CHARS`
/// and cuts cleanly on UTF-8 / Unicode scalar boundaries when over limit.
pub fn project_subagent_completed_summary(raw: &str) -> ProjectedCompletedSummary {
    let char_count = raw.chars().count();
    if char_count <= MAX_SUBAGENT_SUMMARY_CHARS {
        return ProjectedCompletedSummary { summary: raw.to_owned(), summary_truncated: false };
    }
    let marker_chars = SUMMARY_TRUNCATION_MARKER.chars().count();
    let tail_chars = MAX_SUBAGENT_SUMMARY_CHARS.saturating_sub(marker_chars + SUMMARY_HEAD_CHARS);
    let head: String = raw.chars().take(SUMMARY_HEAD_CHARS).collect();
    let tail: String = raw.chars().skip(char_count.saturating_sub(tail_chars)).collect();
    ProjectedCompletedSummary { summary: format!("{head}{SUMMARY_TRUNCATION_MARKER}{tail}"), summary_truncated: true }
}

/// `subagentPartialWorkNotes`: sanitizes partial assistant findings (including secret-named blocks)
/// for handover to the parent when a child hits a turn/tool/deadline limit.
pub fn subagent_partial_work_notes(reports: &[&str]) -> String {
    sanitize_partial_findings_for_parent(reports)
}

/// Formats changed-file partial work notes (`subagentPartialWorkNotes(paths, untracked, incomplete)`):
/// keeps every path whole on its own bullet line even when names contain commas or "and", lists at
/// most 20 paths, appends `- and N more` for any unlisted + untracked paths, and adds an
/// incompleteness warning when the helper had not finished stopping.
pub fn subagent_partial_work_notes_list(
    changed_files: &[String],
    untracked_changes: usize,
    incomplete_stop: bool,
) -> Vec<String> {
    if changed_files.is_empty() && untracked_changes == 0 {
        return Vec::new();
    }
    let mut lines: Vec<String> = vec!["Files it changed:".to_owned()];
    let max_listed = 20usize;
    let listed = changed_files.len().min(max_listed);
    for path in changed_files.iter().take(listed) {
        lines.push(format!("- {path}"));
    }
    let remaining = changed_files.len().saturating_sub(listed) + untracked_changes;
    if remaining > 0 {
        lines.push(format!("- and {remaining} more"));
    }
    if incomplete_stop {
        lines.push("The helper had not finished stopping, so this list may be incomplete.".to_owned());
    }
    vec![lines.join("\n")]
}

/// Validates and sanitizes live `steer()` / `followUp()` guidance sent to an active child.
pub fn validate_and_sanitize_child_guidance(instruction: &str) -> Result<String, String> {
    if instruction.trim().is_empty()
        || instruction.contains('\0')
        || instruction.chars().count() > MAX_SUBAGENT_GUIDANCE_CHARS
    {
        return Err("Invalid subagent guidance: must be non-empty, <= 8000 chars, and NUL-free.".to_owned());
    }
    Ok(sanitize_subagent_text(instruction))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildScope {
    pub generation_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub execution: SubagentExecutionModeV2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildAbortReason {
    GenerationCancelled,
    ChatDeleted,
    WorkspaceRevoked,
    Shutdown,
    ExplicitStop,
}

/// The live child's abort (TS `entry.cancellation.abort(reason); agent.abort()`).
pub type SubagentRuntimeAbortHook = Arc<dyn Fn(ChildAbortReason) + Send + Sync>;

fn lock_std<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Handle to one live child registered in [`SubagentRuntimeRegistry`].
pub struct SubagentRuntimeChildHandle {
    pub child_id: String,
    pub scope: ChildScope,
    /// TS `entry.runId`: the run this child executes (detach/reattach match on it).
    pub run_id: Option<String>,
    deployment_key: Option<String>,
    started: AtomicBool,
    finished: AtomicBool,
    cancelled: AtomicBool,
    cleanup_pending: AtomicBool,
    provider_responded: AtomicBool,
    detached_to_background: AtomicBool,
    cancel_reason: std::sync::Mutex<Option<ChildAbortReason>>,
    abort: std::sync::Mutex<Option<SubagentRuntimeAbortHook>>,
    steers: Mutex<Vec<String>>,
    follow_ups: Mutex<Vec<String>>,
    quarantined_deployments: Arc<Mutex<HashSet<String>>>,
    drain_notify: Arc<tokio::sync::Notify>,
}

impl SubagentRuntimeChildHandle {
    pub fn mark_started(&self) {
        self.started.store(true, Ordering::Release);
    }

    pub fn mark_finished(&self) {
        self.finished.store(true, Ordering::Release);
        self.drain_notify.notify_waiters();
    }

    pub fn mark_provider_response(&self) {
        self.provider_responded.store(true, Ordering::Release);
    }

    pub fn effective_execution(&self) -> SubagentExecutionModeV2 {
        if self.detached_to_background.load(Ordering::Acquire) {
            SubagentExecutionModeV2::Background
        } else {
            self.scope.execution
        }
    }

    pub fn has_provider_response(&self) -> bool {
        self.provider_responded.load(Ordering::Acquire)
    }

    pub async fn mark_cleanup_pending(&self) {
        self.cleanup_pending.store(true, Ordering::Release);
        if let Some(ref dep) = self.deployment_key {
            self.quarantined_deployments.lock().await.insert(dep.clone());
        }
    }

    pub fn is_cleanup_pending(&self) -> bool {
        self.cleanup_pending.load(Ordering::Acquire)
    }

    pub fn is_active(&self) -> bool {
        self.started.load(Ordering::Acquire) && !self.finished.load(Ordering::Acquire)
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// Binds the live child's abort: every later cancel (`abortGeneration`, `abortChat`,
    /// `abortWorkspace`, `shutdown`) reaches it. A child already cancelled is aborted at once.
    pub fn set_abort_hook(&self, hook: SubagentRuntimeAbortHook) {
        let reason = *lock_std(&self.cancel_reason);
        *lock_std(&self.abort) = Some(Arc::clone(&hook));
        if self.is_cancelled() {
            hook(reason.unwrap_or(ChildAbortReason::ExplicitStop));
        }
    }

    /// Synchronous cancel: records the first reason and aborts the live child once.
    pub fn cancel_now(&self, reason: ChildAbortReason) {
        let first = !self.cancelled.swap(true, Ordering::AcqRel);
        if first {
            *lock_std(&self.cancel_reason) = Some(reason);
            let hook = lock_std(&self.abort).clone();
            if let Some(hook) = hook {
                hook(reason);
            }
        }
    }

    pub async fn cancel(&self, reason: ChildAbortReason) {
        self.cancel_now(reason);
    }

    pub async fn cancel_reason(&self) -> Option<ChildAbortReason> {
        *lock_std(&self.cancel_reason)
    }

    pub async fn steer(&self, instruction: &str) -> Result<String, String> {
        if !self.is_active() {
            return Err("Subagent child is not active.".to_owned());
        }
        let safe = validate_and_sanitize_child_guidance(instruction)?;
        self.steers.lock().await.push(safe.clone());
        Ok(safe)
    }

    pub async fn follow_up(&self, instruction: &str) -> Result<String, String> {
        if !self.is_active() {
            return Err("Subagent child is not active.".to_owned());
        }
        let safe = validate_and_sanitize_child_guidance(instruction)?;
        self.follow_ups.lock().await.push(safe.clone());
        Ok(safe)
    }

    pub async fn take_steers(&self) -> Vec<String> {
        std::mem::take(&mut *self.steers.lock().await)
    }

    pub async fn take_follow_ups(&self) -> Vec<String> {
        std::mem::take(&mut *self.follow_ups.lock().await)
    }
}

/// `SubagentRuntimeRegistry`: tracks live foreground and background subagent children,
/// enforces app-wide capacity, separates foreground `abortGeneration`/`hasLiveChatChildren`
/// from background runs while keeping `abortChat`/`abortWorkspace`/`shutdown` complete.
pub struct SubagentRuntimeRegistry {
    max_children: usize,
    shutting_down: AtomicBool,
    children: std::sync::Mutex<HashMap<String, Arc<SubagentRuntimeChildHandle>>>,
    quarantined_deployments: Arc<Mutex<HashSet<String>>>,
    drain_notify: Arc<tokio::sync::Notify>,
}

impl SubagentRuntimeRegistry {
    pub fn new(max_children: Option<usize>) -> Self {
        Self {
            max_children: max_children.unwrap_or(DEFAULT_MAX_APP_SUBAGENT_CHILDREN),
            shutting_down: AtomicBool::new(false),
            children: std::sync::Mutex::new(HashMap::new()),
            quarantined_deployments: Arc::new(Mutex::new(HashSet::new())),
            drain_notify: Arc::new(tokio::sync::Notify::new()),
        }
    }

    fn matching(&self, keep: impl Fn(&SubagentRuntimeChildHandle) -> bool) -> Vec<Arc<SubagentRuntimeChildHandle>> {
        lock_std(&self.children).values().filter(|c| keep(c)).cloned().collect()
    }

    pub async fn create(
        &self,
        child_id: String,
        scope: ChildScope,
        deployment_key: Option<&str>,
    ) -> Result<Arc<SubagentRuntimeChildHandle>, String> {
        self.create_for_run(child_id, None, scope, deployment_key).await
    }

    /// TS `create(spec)` with `spec.runId`: the child is found again by its run id.
    pub async fn create_for_run(
        &self,
        child_id: String,
        run_id: Option<String>,
        scope: ChildScope,
        deployment_key: Option<&str>,
    ) -> Result<Arc<SubagentRuntimeChildHandle>, String> {
        if self.shutting_down.load(Ordering::Acquire) {
            return Err("Subagent runtime is shutting down.".to_owned());
        }
        if let Some(dep) = deployment_key
            && self.quarantined_deployments.lock().await.contains(dep)
        {
            return Err(format!("Deployment '{dep}' is waiting for an unresponsive request to settle."));
        }
        let mut guard = lock_std(&self.children);
        if guard.len() >= self.max_children {
            return Err("The app-wide subagent runtime limit was reached.".to_owned());
        }
        if guard.contains_key(&child_id) {
            return Err("Subagent child identity was reused.".to_owned());
        }
        let handle = Arc::new(SubagentRuntimeChildHandle {
            child_id: child_id.clone(),
            scope,
            run_id,
            deployment_key: deployment_key.map(str::to_owned),
            started: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            cleanup_pending: AtomicBool::new(false),
            provider_responded: AtomicBool::new(false),
            detached_to_background: AtomicBool::new(false),
            cancel_reason: std::sync::Mutex::new(None),
            abort: std::sync::Mutex::new(None),
            steers: Mutex::new(Vec::new()),
            follow_ups: Mutex::new(Vec::new()),
            quarantined_deployments: self.quarantined_deployments.clone(),
            drain_notify: self.drain_notify.clone(),
        });
        guard.insert(child_id, handle.clone());
        Ok(handle)
    }

    pub async fn release(&self, child_id: &str) {
        let removed_dep = {
            let mut guard = lock_std(&self.children);
            let removed = guard.remove(child_id);
            if let Some(h) = removed {
                h.mark_finished();
                let dep = h.deployment_key.clone();
                let still_pending = dep.as_ref().is_some_and(|d| {
                    guard.values().any(|c| c.deployment_key.as_deref() == Some(d.as_str()) && c.is_cleanup_pending())
                });
                if !still_pending { dep } else { None }
            } else {
                None
            }
        };
        if let Some(dep) = removed_dep {
            self.quarantined_deployments.lock().await.remove(&dep);
        }
        self.drain_notify.notify_waiters();
    }

    pub async fn quarantine_deployment(&self, deployment_key: &str) {
        self.quarantined_deployments.lock().await.insert(deployment_key.to_owned());
    }

    pub async fn clear_quarantine(&self, deployment_key: &str) {
        self.quarantined_deployments.lock().await.remove(deployment_key);
    }

    pub async fn is_deployment_quarantined(&self, deployment_key: &str) -> bool {
        self.quarantined_deployments.lock().await.contains(deployment_key)
    }

    pub async fn active_count(&self) -> usize {
        self.active_count_now()
    }

    pub fn active_count_now(&self) -> usize {
        lock_std(&self.children).len()
    }

    pub async fn has_generation_children(&self, generation_id: &str) -> bool {
        !self.matching(|c| c.scope.generation_id == generation_id).is_empty()
    }

    pub async fn has_chat_provider_response(&self, chat_id: &str) -> bool {
        !self.matching(|c| c.scope.chat_id == chat_id && c.has_provider_response()).is_empty()
    }

    /// Transitions a foreground child into the background lane (`detachToBackground`)
    /// only when `(chat_id, workspace_id)` matches exactly.
    pub async fn detach_to_background(&self, chat_id: &str, workspace_id: &str, child_id: &str) -> bool {
        let guard = lock_std(&self.children);
        if let Some(child) = guard.get(child_id)
            && child.scope.chat_id == chat_id
            && child.scope.workspace_id == workspace_id
            && child.effective_execution() == SubagentExecutionModeV2::Foreground
        {
            child.detached_to_background.store(true, Ordering::Release);
            return true;
        }
        false
    }

    /// Re-attaches a detached child back into foreground on pre-launch rollback (`reattachToForeground`).
    pub async fn reattach_to_foreground(&self, chat_id: &str, workspace_id: &str, child_id: &str) -> bool {
        let guard = lock_std(&self.children);
        if let Some(child) = guard.get(child_id)
            && child.scope.chat_id == chat_id
            && child.scope.workspace_id == workspace_id
            && child.detached_to_background.load(Ordering::Acquire)
        {
            child.detached_to_background.store(false, Ordering::Release);
            return true;
        }
        false
    }

    /// TS `detachToBackground(scope, runId)`: the live, uncancelled foreground child running
    /// `run_id` in this chat and workspace moves to the background lane, so parent-turn
    /// completion and `abortGeneration` no longer abort it.
    pub fn detach_run_to_background(&self, chat_id: &str, workspace_id: &str, run_id: &str) -> bool {
        let guard = lock_std(&self.children);
        for child in guard.values() {
            if child.run_id.as_deref() == Some(run_id)
                && child.scope.chat_id == chat_id
                && child.scope.workspace_id == workspace_id
                && child.effective_execution() == SubagentExecutionModeV2::Foreground
                && !child.finished.load(Ordering::Acquire)
                && !child.is_cancelled()
            {
                child.detached_to_background.store(true, Ordering::Release);
                return true;
            }
        }
        false
    }

    /// TS `reattachToForeground(scope, runId)`: rolls back a detach whose background launch
    /// failed before the child was handed over.
    pub fn reattach_run_to_foreground(&self, chat_id: &str, workspace_id: &str, run_id: &str) -> bool {
        let guard = lock_std(&self.children);
        for child in guard.values() {
            if child.run_id.as_deref() == Some(run_id)
                && child.scope.chat_id == chat_id
                && child.scope.workspace_id == workspace_id
                && child.detached_to_background.load(Ordering::Acquire)
                && !child.finished.load(Ordering::Acquire)
            {
                child.detached_to_background.store(false, Ordering::Release);
                return true;
            }
        }
        false
    }

    /// Foreground-only live chat check (`hasLiveChatChildren`): background children and
    /// cleanup-pending children do NOT hold the parent chat turn.
    pub async fn has_live_chat_children(&self, chat_id: &str) -> bool {
        self.has_live_chat_children_now(chat_id)
    }

    pub fn has_live_chat_children_now(&self, chat_id: &str) -> bool {
        !self
            .matching(|c| {
                c.scope.chat_id == chat_id
                    && c.effective_execution() == SubagentExecutionModeV2::Foreground
                    && !c.is_cancelled()
                    && !c.is_cleanup_pending()
            })
            .is_empty()
    }

    /// All children (foreground + background) for chat deletion fencing (`hasChatChildren`).
    pub async fn has_chat_children(&self, chat_id: &str) -> bool {
        self.has_chat_children_now(chat_id)
    }

    pub fn has_chat_children_now(&self, chat_id: &str) -> bool {
        !self.matching(|c| c.scope.chat_id == chat_id).is_empty()
    }

    pub async fn has_workspace_children(&self, workspace_id: &str) -> bool {
        self.has_workspace_children_now(workspace_id)
    }

    pub fn has_workspace_children_now(&self, workspace_id: &str) -> bool {
        !self.matching(|c| c.scope.workspace_id == workspace_id).is_empty()
    }

    /// Cancels foreground children of `generation_id` ONLY; background children survive.
    pub async fn abort_generation(&self, generation_id: &str) -> usize {
        self.abort_generation_now(generation_id)
    }

    pub fn abort_generation_now(&self, generation_id: &str) -> usize {
        let targets = self.matching(|c| {
            c.scope.generation_id == generation_id && c.effective_execution() == SubagentExecutionModeV2::Foreground
        });
        for c in &targets {
            c.cancel_now(ChildAbortReason::GenerationCancelled);
        }
        targets.len()
    }

    /// Cancels ALL children (foreground + background) in `chat_id`.
    pub async fn abort_chat(&self, chat_id: &str) -> usize {
        self.abort_chat_now(chat_id)
    }

    pub fn abort_chat_now(&self, chat_id: &str) -> usize {
        let targets = self.matching(|c| c.scope.chat_id == chat_id);
        for c in &targets {
            c.cancel_now(ChildAbortReason::ChatDeleted);
        }
        targets.len()
    }

    /// Cancels ALL children (foreground + background) in `workspace_id`.
    pub async fn abort_workspace(&self, workspace_id: &str) -> usize {
        self.abort_workspace_now(workspace_id)
    }

    pub fn abort_workspace_now(&self, workspace_id: &str) -> usize {
        let targets = self.matching(|c| c.scope.workspace_id == workspace_id);
        for c in &targets {
            c.cancel_now(ChildAbortReason::WorkspaceRevoked);
        }
        targets.len()
    }

    /// Cancels all children and marks the registry shutting down.
    pub async fn shutdown(&self) -> usize {
        self.shutdown_now()
    }

    pub fn shutdown_now(&self) -> usize {
        self.shutting_down.store(true, Ordering::Release);
        let targets = self.matching(|_| true);
        for c in &targets {
            c.cancel_now(ChildAbortReason::Shutdown);
        }
        targets.len()
    }

    /// Cancels all children and waits up to `timeout_ms` for every child to release.
    /// Returns `true` when all children settled cleanly, `false` when non-cooperative work
    /// remains active after the deadline.
    pub async fn shutdown_with_timeout(&self, timeout_ms: u64) -> bool {
        let _ = self.shutdown().await;
        if self.active_count().await == 0 {
            return true;
        }
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        loop {
            if self.active_count().await == 0 {
                return true;
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return false;
            }
            drop(tokio::time::timeout(remaining, self.drain_notify.notified()).await);
        }
    }
}

#[derive(Debug, Clone)]
pub struct ChildRunnerPolicy {
    pub max_turns: u32,
    pub max_tool_calls: u32,
    pub deadline_ms: u64,
    pub max_tokens: u64,
    pub reserve_report_turn: bool,
    pub is_bot_run: bool,
}

impl Default for ChildRunnerPolicy {
    fn default() -> Self {
        Self {
            max_turns: 24,
            max_tool_calls: 64,
            deadline_ms: 180_000,
            max_tokens: 4_000_000,
            reserve_report_turn: true,
            is_bot_run: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ChildTurnOutput {
    pub text: String,
    pub tool_calls: Vec<String>,
    pub tokens_used: u64,
    pub stop_reason: String,
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait ChildModelDriver: Send + Sync {
    fn run_turn<'a>(&'a self, turn_index: u32, report_only: bool) -> BoxFuture<'a, Result<ChildTurnOutput, String>>;
}

fn make_task_result(
    request: &SubagentTaskRequest,
    status: SubagentTaskStatus,
    summary: String,
    summary_truncated: Option<bool>,
    warning: Option<String>,
) -> SubagentTaskResult {
    SubagentTaskResult {
        role: request.role,
        label: request.label.clone(),
        status,
        summary,
        summary_truncated,
        warning,
        structured_output: None,
        structured_output_status: None,
        structured_output_source: None,
        output_schema_digest: None,
        acceptance_status: None,
        acceptance_blockers: None,
        lsp_blocker_count: None,
        lsp_blockers: None,
        usage: None,
        watchdog_status: None,
        changed_files: None,
    }
}

/// `runSubagentChild`: executes a bounded child turn loop with report-budget reservation on
/// turn/tool/deadline/token limits, single-turn ceiling enforcement, secret-block redaction on
/// partial handover, and strict abort privacy (cancelled children never claim partial verification).
pub async fn run_subagent_child(
    request: &SubagentTaskRequest,
    policy: &ChildRunnerPolicy,
    handle: &SubagentRuntimeChildHandle,
    driver: &dyn ChildModelDriver,
    clock: Option<&dyn Clock>,
) -> SubagentTaskResult {
    let sys_clock = SystemClock::new();
    let clk = clock.unwrap_or(&sys_clock);
    if handle.is_cancelled() {
        return make_task_result(
            request,
            SubagentTaskStatus::Interrupted,
            String::new(),
            None,
            Some("Subagent was cancelled before starting.".to_owned()),
        );
    }

    handle.mark_started();
    let started_at = clk.now_ms();
    let mut turns_used = 0u32;
    let mut tools_used = 0u32;
    let mut tokens_used = 0u64;
    let mut partial_texts: Vec<String> = Vec::new();
    let mut report_only = false;
    let mut report_reason: Option<&'static str> = None;

    loop {
        if handle.is_cancelled() {
            handle.mark_finished();
            return make_task_result(
                request,
                SubagentTaskStatus::Interrupted,
                String::new(),
                None,
                Some("Subagent run was cancelled.".to_owned()),
            );
        }

        let elapsed = (clk.now_ms() - started_at).max(0) as u64;
        if elapsed >= policy.deadline_ms {
            handle.mark_finished();
            let refs: Vec<&str> = partial_texts.iter().map(String::as_str).collect();
            let notes = subagent_partial_work_notes(&refs);
            let summary = if notes.is_empty() {
                "Timed out before producing findings.".to_owned()
            } else {
                format!("Unverified partial findings (time limit reached):\n{notes}")
            };
            let proj = project_subagent_completed_summary(&summary);
            let warning = if policy.is_bot_run {
                "Reached the 60-minute limit for Bot replies; partial findings are incomplete, unverified.".to_owned()
            } else {
                "Subagent reached its deadline.".to_owned()
            };
            return make_task_result(
                request,
                SubagentTaskStatus::TimedOut,
                proj.summary,
                if proj.summary_truncated { Some(true) } else { None },
                Some(warning),
            );
        }

        if turns_used >= policy.max_turns {
            break;
        }

        // Single-turn child never sends an extra reporting turn; multi-turn child reserves its
        // final authorized turn for a text-only report when hitting turn/tool/token/Bot-deadline ceilings.
        if policy.max_turns > 1 && policy.reserve_report_turn && !report_only {
            let is_last_turn = turns_used + 1 == policy.max_turns;
            let tool_ceiling = tools_used >= policy.max_tool_calls;
            let token_ceiling = policy.max_tokens > 0
                && tokens_used > 0
                && (tokens_used >= policy.max_tokens || tokens_used.saturating_mul(2) >= policy.max_tokens);
            let bot_deadline_ceiling = policy.is_bot_run
                && policy.deadline_ms > 0
                && policy.deadline_ms.saturating_sub(elapsed) <= (policy.deadline_ms / 10).max(1_000);
            if token_ceiling {
                report_only = true;
                report_reason = Some("token allowance");
            } else if bot_deadline_ceiling {
                report_only = true;
                report_reason = Some("remaining deadline");
            } else if tool_ceiling {
                report_only = true;
                report_reason = Some("tool-call limit");
            } else if is_last_turn {
                report_only = true;
                report_reason = Some("turn limit");
            }
        }

        turns_used += 1;
        let out = match driver.run_turn(turns_used, report_only).await {
            Ok(o) => o,
            Err(err) => {
                handle.mark_finished();
                return make_task_result(
                    request,
                    SubagentTaskStatus::Failed,
                    String::new(),
                    None,
                    Some(sanitize_subagent_text(&err)),
                );
            }
        };

        if handle.is_cancelled() {
            handle.mark_finished();
            return make_task_result(
                request,
                SubagentTaskStatus::Interrupted,
                String::new(),
                None,
                Some("Subagent run was cancelled.".to_owned()),
            );
        }

        tokens_used = tokens_used.saturating_add(out.tokens_used);
        if out.stop_reason == "aborted" {
            handle.mark_finished();
            return make_task_result(
                request,
                SubagentTaskStatus::Failed,
                String::new(),
                None,
                Some("Subagent turn was aborted.".to_owned()),
            );
        }

        if out.stop_reason == "length" {
            handle.mark_finished();
            return make_task_result(
                request,
                SubagentTaskStatus::Failed,
                String::new(),
                None,
                Some("Child response truncated due to length limit.".to_owned()),
            );
        }

        if report_only {
            handle.mark_finished();
            // Report-only turn cannot execute stale tool names or start another provider turn.
            if !out.tool_calls.is_empty() || out.stop_reason == "toolUse" {
                return make_task_result(
                    request,
                    SubagentTaskStatus::Failed,
                    String::new(),
                    None,
                    Some("Subagent did not provide a final text report.".to_owned()),
                );
            }
            let report_sources: Vec<&str> = if !out.text.trim().is_empty() {
                vec![out.text.as_str()]
            } else {
                partial_texts.iter().map(String::as_str).collect()
            };
            let safe = subagent_partial_work_notes(&report_sources);
            let proj = project_subagent_completed_summary(&safe);
            let elapsed_after = (clk.now_ms() - started_at).max(0) as u64;
            if policy.is_bot_run && elapsed_after >= policy.deadline_ms {
                return make_task_result(
                    request,
                    SubagentTaskStatus::TimedOut,
                    proj.summary,
                    if proj.summary_truncated { Some(true) } else { None },
                    Some(
                        "Reached the 60-minute limit for Bot replies; partial report is incomplete, unverified."
                            .to_owned(),
                    ),
                );
            }
            let reason = report_reason.unwrap_or("turn limit");
            let status =
                if reason == "token allowance" { SubagentTaskStatus::Interrupted } else { SubagentTaskStatus::Failed };
            return make_task_result(
                request,
                status,
                proj.summary,
                if proj.summary_truncated { Some(true) } else { None },
                Some(format!("Subagent reached its {reason}; report is incomplete, unverified.")),
            );
        }

        if !out.text.trim().is_empty() {
            partial_texts.push(out.text.clone());
        }

        if out.tool_calls.is_empty() {
            handle.mark_finished();
            let safe = sanitize_subagent_text(&out.text);
            let proj = project_subagent_completed_summary(&safe);
            return make_task_result(
                request,
                SubagentTaskStatus::Completed,
                proj.summary,
                if proj.summary_truncated { Some(true) } else { None },
                None,
            );
        }

        tools_used = tools_used.saturating_add(out.tool_calls.len() as u32);
    }

    handle.mark_finished();
    if policy.max_turns == 1 {
        return make_task_result(
            request,
            SubagentTaskStatus::Failed,
            String::new(),
            None,
            Some("Subagent exhausted its turn limit.".to_owned()),
        );
    }
    let refs: Vec<&str> = partial_texts.iter().map(String::as_str).collect();
    let safe = subagent_partial_work_notes(&refs);
    let proj = project_subagent_completed_summary(&safe);
    make_task_result(
        request,
        SubagentTaskStatus::Failed,
        proj.summary,
        if proj.summary_truncated { Some(true) } else { None },
        Some("Subagent exhausted its turn limit; report is incomplete, unverified.".to_owned()),
    )
}

/// Bounds an irreducible active tool output so it fits comfortably inside the child model's
/// context window before the next provider call (preventing unnecessary summary churn).
pub fn bound_irreducible_child_tool_output(text: &str, context_window_tokens: u64) -> String {
    let max_chars = ((context_window_tokens.max(1_024) as usize) * 2).min(32_000);
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let notice = "\n\n[Tool output payload omitted to stay within the model context window.]\n";
    let keep = max_chars.saturating_sub(notice.len()).min(256);
    let prefix: String = text.chars().take(keep).collect();
    format!("{prefix}{notice}")
}

/// Binding metadata emitted by `build_production_subagent_child_tools`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundApprovalBinding {
    pub kind: String,
    pub tool_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceWriteApprovalBinding {
    pub tool_name: String,
    pub operation: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpMutationApprovalBinding {
    pub child_agent_tool_name: String,
    pub server_id: String,
    pub remote_tool_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellApprovalBinding {
    pub tool_name: String,
}

pub type ChildToolExecuteFn =
    Arc<dyn Fn(String, Value) -> BoxFuture<'static, Result<AgentToolResult, String>> + Send + Sync>;

/// TS `validateToolArguments(childTool, toolCall)` for a cached fork's permitted tool: the
/// arguments coerced by the child's own schema, or pi's validation error.
fn cached_fork_validated_arguments(tool_name: &str, schema: &Value, args: &Value) -> Result<Value, String> {
    let to_aiden = |value: &Value| aiden_json::parse(&value.to_string()).unwrap_or(aiden_json::Value::Null);
    let schema = to_aiden(schema);
    let empty = aiden_json::Object::new();
    let parsed = to_aiden(args);
    let (object, error) = match &parsed {
        aiden_json::Value::Object(object) => (object, None),
        aiden_json::Value::Null => (&empty, None),
        _ => (&empty, Some("arguments must be an object")),
    };
    aiden_agent_core::validate::validate_tool_arguments(tool_name, &schema, object, error)
        .map(|validated| cached_fork_serde_value(&aiden_json::Value::Object(validated)))
}

/// A parent tool declaration's JSON as the child's tool shape carries it.
fn cached_fork_serde_value(value: &aiden_json::Value) -> Value {
    serde_json::from_str(&aiden_json::to_string(value)).unwrap_or(Value::Null)
}

pub struct AssembledChildTool {
    pub name: String,
    pub label: String,
    pub description: String,
    pub parameters: Value,
    pub execute: ChildToolExecuteFn,
}

impl AssembledChildTool {
    pub async fn invoke(&self, call_id: &str, args: Value) -> Result<AgentToolResult, String> {
        (self.execute)(call_id.to_owned(), args).await
    }
}

pub struct ProductionChildToolsAssembly {
    pub tools: Vec<AssembledChildTool>,
    pub outbound_approval_bindings: Vec<OutboundApprovalBinding>,
    pub workspace_write_approval_bindings: Vec<WorkspaceWriteApprovalBinding>,
    pub mcp_mutation_approval_bindings: Vec<McpMutationApprovalBinding>,
    pub shell_approval_bindings: Vec<ShellApprovalBinding>,
}

pub type ChildMcpToolExecFn =
    Arc<dyn Fn(String, String, String, Value) -> BoxFuture<'static, Result<AgentToolResult, String>> + Send + Sync>;

/// Backend executors for `build_production_subagent_child_tools`; `mcp_tool` takes (server, tool, call id, arguments).
/// Every privileged capability invokes its real injected service backend; when a backend is
/// absent, execution fails closed rather than fabricating success.
#[derive(Default, Clone)]
pub struct ProductionChildToolExecutors {
    pub web_search: Option<ChildToolExecuteFn>,
    pub mcp_tool: Option<ChildMcpToolExecFn>,
    pub write_file: Option<ChildToolExecuteFn>,
    pub edit_file: Option<ChildToolExecuteFn>,
    pub run_command: Option<ChildToolExecuteFn>,
}

#[derive(Default)]
pub struct BuildProductionChildToolsInput {
    pub authority: Option<SubagentAuthorityV2>,
    pub current_authority: Option<Arc<dyn Fn() -> Option<SubagentAuthorityV2> + Send + Sync>>,
    pub require_current_authority: bool,
    pub workspace_root: Option<std::path::PathBuf>,
    pub read_tool_ceiling: Vec<aiden_tools::subagent_coding::SubagentToolName>,
    /// TS `allowedWriteTools`: a custom agent's narrowed write tools; `None` mounts every write
    /// tool the authority grants, `Some` mounts (and binds approvals for) only those listed.
    pub allowed_write_tools: Option<Vec<String>>,
    pub network_budget: Option<Arc<Mutex<SubagentNetworkBudgetV2>>>,
    pub mcp_mutations_enabled: bool,
    pub shell_enabled: bool,
    pub executors: ProductionChildToolExecutors,
    pub contact_supervisor: Option<Arc<crate::escalation_v2::ContactSupervisorTool>>,
    pub clock: Option<Arc<dyn Clock>>,
    /// TS `input.permission`: the parent workspace permission (`"none"`, `"ask"`, `"full"`).
    /// `"none"` mounts no read tools and refuses write and shell; `None` leaves the authority as
    /// the only gate.
    pub permission: Option<String>,
    /// TS `capabilityProfile: { kind: "subagent", role, inheritedCeiling }`: with a role, the
    /// read tools mount through [`crate::capability_profile::assemble_agent_tools_for_mode`]
    /// (parent permission x role x inherited ceiling); `None` keeps the bare ceiling.
    pub role: Option<crate::wire::SubagentRole>,
}

fn check_live_authority(
    initial: &SubagentAuthorityV2,
    current_fn: Option<&Arc<dyn Fn() -> Option<SubagentAuthorityV2> + Send + Sync>>,
    clock: &Arc<dyn Clock>,
    label: &str,
) -> Result<SubagentAuthorityV2, String> {
    let live = if let Some(f) = current_fn {
        let Some(cur) = f() else {
            return Err(format!("Subagent {label} authority expired or revoked."));
        };
        if cur.grant_id != initial.grant_id || cur.run_id != initial.run_id {
            return Err(format!("Subagent {label} authority expired or revoked."));
        }
        cur
    } else {
        initial.clone()
    };
    if clock.now_ms() >= live.expires_at {
        return Err(format!("Subagent {label} authority expired or revoked."));
    }
    Ok(live)
}

/// The `contact_supervisor` child tool (TS `createContactSupervisorTool` as an `AgentTool`):
/// rechecks the live authority, then runs the escalation.
pub fn contact_supervisor_child_tool(
    esc_tool: Arc<crate::escalation_v2::ContactSupervisorTool>,
    auth: SubagentAuthorityV2,
    current_authority: Option<Arc<dyn Fn() -> Option<SubagentAuthorityV2> + Send + Sync>>,
    clock: Arc<dyn Clock>,
) -> AssembledChildTool {
    AssembledChildTool {
        name: crate::escalation_v2::CONTACT_SUPERVISOR_TOOL_NAME.to_owned(),
        label: "Contact Supervisor".to_owned(),
        description: "Send a bounded progress update, decision request, or user interview request.".to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "kind": { "type": "string", "enum": ["need_decision", "interview_request", "progress_update"] },
                "summary": { "type": "string" },
                "options": { "type": "array", "items": { "type": "string" } },
                "blocking": { "type": "boolean" }
            },
            "required": ["kind", "summary"]
        }),
        execute: Arc::new(move |call_id, args| {
            let a = auth.clone();
            let cur_fn = current_authority.clone();
            let clk = clock.clone();
            let esc = Arc::clone(&esc_tool);
            Box::pin(async move {
                check_live_authority(&a, cur_fn.as_ref(), &clk, "escalation")?;
                let res = esc.execute(&call_id, &args).await?;
                Ok(AgentToolResult::text(res.text))
            })
        }),
    }
}

/// `buildProductionSubagentChildTools`: assembles only the tools explicitly authorized by
/// exact V2 authority (withholds all ambient/privileged tools without authority).
/// Never fabricates tool outputs: every tool delegates to its real workspace coding tool or
/// injected production executor and fails closed when unavailable.
pub fn build_production_subagent_child_tools(
    input: BuildProductionChildToolsInput,
) -> Result<ProductionChildToolsAssembly, String> {
    let mut assembly = ProductionChildToolsAssembly {
        tools: Vec::new(),
        outbound_approval_bindings: Vec::new(),
        workspace_write_approval_bindings: Vec::new(),
        mcp_mutation_approval_bindings: Vec::new(),
        shell_approval_bindings: Vec::new(),
    };
    let Some(auth) = input.authority else {
        return Ok(assembly);
    };
    if input.require_current_authority && input.current_authority.is_none() {
        return Err("Current subagent authority callback is required for tool assembly.".to_owned());
    }
    if auth.execution == SubagentExecutionModeV2::Background {
        if auth.depth != 1 || auth.parent_run_id.is_some() || auth.capabilities.delegation {
            return Err("Background subagents are restricted to depth-1 non-delegating fresh runs.".to_owned());
        }
        if auth.context != crate::wire::SubagentContextModeV2::Fresh {
            return Err("Background subagents do not support forked context; depth-1 non-delegating fresh runs only."
                .to_owned());
        }
    }
    let budget = input.network_budget.unwrap_or_else(|| Arc::new(Mutex::new(SubagentNetworkBudgetV2::new())));
    let clock = input.clock.unwrap_or_else(|| Arc::new(SystemClock::new()));

    let permission = input.permission.as_deref();
    // 1. Real workspace-pinned read-only coding tools from `aiden-tools` when workspace_read is granted
    // (TS `buildSubagentCapabilityTools` mounts none under a `"none"` workspace).
    if auth.capabilities.workspace_read
        && permission != Some("none")
        && let Some(ref root) = input.workspace_root
        && !input.read_tool_ceiling.is_empty()
    {
        let coding_specs = match input.role {
            Some(role) => {
                let ceiling: Vec<String> = input
                    .read_tool_ceiling
                    .iter()
                    .map(|name| match name {
                        aiden_tools::subagent_coding::SubagentToolName::ReadFile => "read_file",
                        aiden_tools::subagent_coding::SubagentToolName::ListDir => "list_dir",
                        aiden_tools::subagent_coding::SubagentToolName::Glob => "glob",
                        aiden_tools::subagent_coding::SubagentToolName::Grep => "grep",
                    })
                    .map(str::to_owned)
                    .collect();
                // TS `assembleAgentTools({ mode: "subagent", capabilityProfile })`: a child resolves
                // its capability tools and never reads an ambient service (MCP, web, skills).
                use crate::capability_profile as cp;
                let profile = cp::SubagentCapabilityRequest {
                    kind: "subagent".to_owned(),
                    role: role.as_str().to_owned(),
                    feature_policy: None,
                    inherited_ceiling: Some(ceiling),
                };
                let (mut mcp, mut web, mut skills, mut snapshot) = (|| {}, || {}, || {}, || {});
                cp::assemble_agent_tools_for_mode(
                    cp::AssembleAgentToolsInput {
                        mode: Some(cp::AgentToolAssemblyMode::Subagent),
                        workspace_root: root,
                        permission: permission.unwrap_or("ask"),
                        has_capability_profile_key: true,
                        capability_profile: Some(&profile),
                        create_subagent_tool: None,
                    },
                    &mut cp::AmbientToolSources {
                        configured_mcp_tools: &mut mcp,
                        web_search_tool_for_generation: &mut web,
                        skills_enabled: &mut skills,
                        skill_snapshot: &mut snapshot,
                    },
                )
                .map_err(|e| format!("Failed to mount subagent coding tools: {e}"))?
            }
            None => aiden_tools::subagent_coding::build_subagent_coding_tools(
                root,
                &input.read_tool_ceiling,
                aiden_tools::subagent_coding::SubagentCodingObserver::default(),
            )
            .map_err(|e| format!("Failed to mount subagent coding tools: {e}"))?,
        };
        for spec in coding_specs {
            let a = auth.clone();
            let cur_fn = input.current_authority.clone();
            let clk = clock.clone();
            let params_json = serde_json::from_str(&aiden_json::to_string(&spec.parameters))
                .unwrap_or_else(|_| json!({ "type": "object" }));
            let spec = Arc::new(spec);
            let spec_exec = Arc::clone(&spec);
            assembly.tools.push(AssembledChildTool {
                name: spec.name.clone(),
                label: spec.label.clone(),
                description: spec.description.clone(),
                parameters: params_json,
                execute: Arc::new(move |call_id, args| {
                    let a = a.clone();
                    let cur_fn = cur_fn.clone();
                    let clk = clk.clone();
                    let spec_exec = Arc::clone(&spec_exec);
                    Box::pin(async move {
                        let live = check_live_authority(&a, cur_fn.as_ref(), &clk, "workspace read")?;
                        if !live.capabilities.workspace_read {
                            return Err("Subagent workspace read capability revoked.".to_owned());
                        }
                        let aiden_args = aiden_json::parse(&args.to_string()).unwrap_or(aiden_json::Value::Null);
                        let call = aiden_tools::seam::ToolCall::new(call_id, aiden_args);
                        let res = (spec_exec.execute)(&call, None).map_err(|e| e.to_string())?;
                        let body = res
                            .content
                            .iter()
                            .map(|c| match c {
                                aiden_tools::seam::ToolContent::Text(t) => t.as_str(),
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        Ok(AgentToolResult::text(body))
                    })
                }),
            });
        }
    }

    // 2. Depth-1 non-nested `contact_supervisor` escalation tool (never mounted at depth >= 2).
    if auth.depth == 1
        && auth.parent_run_id.is_none()
        && let Some(esc_tool) = input.contact_supervisor
    {
        assembly.tools.push(contact_supervisor_child_tool(
            esc_tool,
            auth.clone(),
            input.current_authority.clone(),
            clock.clone(),
        ));
    }

    // 3. Web search tool backed by real injected executor (fail-closed if unavailable).
    if auth.capabilities.web {
        assembly
            .outbound_approval_bindings
            .push(OutboundApprovalBinding { kind: "web".to_owned(), tool_name: "web_search".to_owned() });
        let a = auth.clone();
        let cur_fn = input.current_authority.clone();
        let b = budget.clone();
        let clk = clock.clone();
        let exec_fn = input.executors.web_search.clone();
        assembly.tools.push(AssembledChildTool {
            name: "web_search".to_owned(),
            label: "Web Search".to_owned(),
            description: "Search the web within the subagent's network budget.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "numResults": { "type": "integer" }
                },
                "required": ["query"]
            }),
            execute: Arc::new(move |call_id, args| {
                let a = a.clone();
                let cur_fn = cur_fn.clone();
                let b = b.clone();
                let clk = clk.clone();
                let exec_fn = exec_fn.clone();
                Box::pin(async move {
                    let live = check_live_authority(&a, cur_fn.as_ref(), &clk, "web")?;
                    if !live.capabilities.web {
                        return Err("Subagent web authority expired or revoked.".to_owned());
                    }
                    if !b.lock().await.consume(&live).unwrap_or(false) {
                        return Err("Subagent network budget exhausted.".to_owned());
                    }
                    let Some(exec) = exec_fn else {
                        return Err("Subagent web search executor is unavailable.".to_owned());
                    };
                    exec(call_id, args).await
                })
            }),
        });
    }

    // 4. MCP read & mutation tools backed by real injected MCP executor (fail-closed if unavailable).
    for server in &auth.capabilities.mcp {
        for tool in &server.tools {
            let remote_name = tool.tool_name().to_owned();
            let child_name = format!("mcp__{}__{remote_name}", server.server_id);
            if matches!(tool, SubagentMcpToolScopeV2::Mutating { .. }) {
                if !input.mcp_mutations_enabled {
                    return Err("Subagent MCP mutation tool assembly is unavailable.".to_owned());
                }
                assembly.mcp_mutation_approval_bindings.push(McpMutationApprovalBinding {
                    child_agent_tool_name: child_name.clone(),
                    server_id: server.server_id.clone(),
                    remote_tool_name: remote_name.clone(),
                });
            } else {
                assembly
                    .outbound_approval_bindings
                    .push(OutboundApprovalBinding { kind: "mcp".to_owned(), tool_name: child_name.clone() });
            }
            let a = auth.clone();
            let cur_fn = input.current_authority.clone();
            let b = budget.clone();
            let clk = clock.clone();
            let exec_fn = input.executors.mcp_tool.clone();
            let srv_id = server.server_id.clone();
            let rem_name = remote_name.clone();
            assembly.tools.push(AssembledChildTool {
                name: child_name,
                label: format!("MCP {} {remote_name}", server.server_id),
                description: format!("Invoke authorized MCP tool '{remote_name}'."),
                parameters: json!({ "type": "object" }),
                execute: Arc::new(move |call_id, args| {
                    let a = a.clone();
                    let cur_fn = cur_fn.clone();
                    let b = b.clone();
                    let clk = clk.clone();
                    let exec_fn = exec_fn.clone();
                    let srv_id = srv_id.clone();
                    let rem_name = rem_name.clone();
                    Box::pin(async move {
                        let live = check_live_authority(&a, cur_fn.as_ref(), &clk, "MCP")?;
                        if !b.lock().await.consume(&live).unwrap_or(false) {
                            return Err("Subagent network budget exhausted.".to_owned());
                        }
                        let Some(exec) = exec_fn else {
                            return Err("Subagent MCP executor is unavailable.".to_owned());
                        };
                        exec(srv_id, rem_name, call_id, args).await
                    })
                }),
            });
        }
    }

    // 5. Workspace write/edit tools backed by real injected file-mutation executors (fail-closed if unavailable).
    if auth.capabilities.workspace_write {
        if permission.is_some_and(|p| p != "ask" && p != "full") {
            return Err("Subagent workspace-write permission is unavailable.".to_owned());
        }
        let write_allowed =
            |name: &str| input.allowed_write_tools.as_ref().is_none_or(|allowed| allowed.iter().any(|t| t == name));
        let first_write_tool = assembly.tools.len();
        assembly
            .workspace_write_approval_bindings
            .push(WorkspaceWriteApprovalBinding { tool_name: "write_file".to_owned(), operation: "write".to_owned() });
        assembly
            .workspace_write_approval_bindings
            .push(WorkspaceWriteApprovalBinding { tool_name: "edit_file".to_owned(), operation: "edit".to_owned() });
        let a_w = auth.clone();
        let cur_w = input.current_authority.clone();
        let clk_w = clock.clone();
        let write_exec = input.executors.write_file.clone();
        assembly.tools.push(AssembledChildTool {
            name: "write_file".to_owned(),
            label: "Write File".to_owned(),
            description: "Write a file inside the authorized workspace.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "content": { "type": "string" }
                },
                "required": ["path", "content"]
            }),
            execute: Arc::new(move |call_id, args| {
                let a = a_w.clone();
                let cur_fn = cur_w.clone();
                let clk = clk_w.clone();
                let exec_fn = write_exec.clone();
                Box::pin(async move {
                    let live = check_live_authority(&a, cur_fn.as_ref(), &clk, "workspace write")?;
                    if !live.capabilities.workspace_write {
                        return Err("Subagent workspace write capability revoked.".to_owned());
                    }
                    let Some(exec) = exec_fn else {
                        return Err("Subagent workspace write executor is unavailable.".to_owned());
                    };
                    exec(call_id, args).await
                })
            }),
        });
        let a_e = auth.clone();
        let cur_e = input.current_authority.clone();
        let clk_e = clock.clone();
        let edit_exec = input.executors.edit_file.clone();
        assembly.tools.push(AssembledChildTool {
            name: "edit_file".to_owned(),
            label: "Edit File".to_owned(),
            description: "Edit a file inside the authorized workspace.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "old_string": { "type": "string" },
                    "new_string": { "type": "string" }
                },
                "required": ["path", "old_string", "new_string"]
            }),
            execute: Arc::new(move |call_id, args| {
                let a = a_e.clone();
                let cur_fn = cur_e.clone();
                let clk = clk_e.clone();
                let exec_fn = edit_exec.clone();
                Box::pin(async move {
                    let live = check_live_authority(&a, cur_fn.as_ref(), &clk, "workspace write")?;
                    if !live.capabilities.workspace_write {
                        return Err("Subagent workspace write capability revoked.".to_owned());
                    }
                    let Some(exec) = exec_fn else {
                        return Err("Subagent workspace edit executor is unavailable.".to_owned());
                    };
                    exec(call_id, args).await
                })
            }),
        });
        // TS `allowedWriteTools`: keep only the custom agent's declared write tools and their bindings.
        let mut index = 0;
        assembly.tools.retain(|tool| {
            let keep = index < first_write_tool || write_allowed(&tool.name);
            index += 1;
            keep
        });
        assembly.workspace_write_approval_bindings.retain(|binding| write_allowed(&binding.tool_name));
    }

    // 6. Shell execution tool backed by real injected shell broker executor (fail-closed if unavailable).
    if auth.capabilities.shell {
        if permission == Some("none") {
            return Err("Subagent shell tool assembly is unavailable.".to_owned());
        }
        if !input.shell_enabled {
            return Err("Subagent shell tool assembly is unavailable.".to_owned());
        }
        assembly.shell_approval_bindings.push(ShellApprovalBinding { tool_name: "run_command".to_owned() });
        let a_s = auth.clone();
        let cur_s = input.current_authority.clone();
        let clk_s = clock.clone();
        let shell_exec = input.executors.run_command.clone();
        assembly.tools.push(AssembledChildTool {
            name: "run_command".to_owned(),
            label: "Run Command".to_owned(),
            description: "Run an approved command inside the workspace.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": { "command": { "type": "string" } },
                "required": ["command"]
            }),
            execute: Arc::new(move |call_id, args| {
                let a = a_s.clone();
                let cur_fn = cur_s.clone();
                let clk = clk_s.clone();
                let exec_fn = shell_exec.clone();
                Box::pin(async move {
                    let live = check_live_authority(&a, cur_fn.as_ref(), &clk, "shell")?;
                    if !live.capabilities.shell {
                        return Err("Subagent shell capability revoked.".to_owned());
                    }
                    let Some(exec) = exec_fn else {
                        return Err("Subagent shell executor is unavailable.".to_owned());
                    };
                    exec(call_id, args).await
                })
            }),
        });
    }

    Ok(assembly)
}

// ============================================================================
// Event-driven child session runner (`runSubagentChild` from subagent-child-runner.ts)
// ============================================================================

#[derive(Debug, Clone)]
pub enum SubagentChildContentBlock {
    Text { text: String, text_signature: Option<String> },
    Thinking { thinking: String, thinking_signature: Option<String> },
    ToolCall { id: String, name: String, arguments: Value },
}

#[derive(Debug, Clone)]
pub struct SubagentChildMessage {
    pub role: String,
    pub content: Vec<SubagentChildContentBlock>,
    pub stop_reason: String,
    pub error_message: Option<String>,
    pub total_tokens: u64,
    pub timestamp: i64,
    /// pi `AssistantMessage.model`: the model id the provider says answered (TS `message.model`).
    pub model: Option<String>,
    /// pi `AssistantMessage.usage` per field (TS `reportedTokens(message.usage)`).
    pub usage: Option<SubagentChildMessageUsage>,
}

/// Per-field provider usage of one assistant message (TS `reportedTokens` + `usage.cost.total`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SubagentChildMessageUsage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cost_total: Option<f64>,
}

/// TS `RunSubagentChildInput.responseModelVerification` (enabled) plus the expected runtime
/// (`input.runtime.provider.id ?? model.provider`, `input.runtime.model.id`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubagentResponseModelVerificationPolicy {
    pub expected_provider_id: String,
    pub expected_model_id: String,
    pub aliases: Option<std::collections::HashMap<String, Vec<String>>>,
}

impl SubagentChildMessage {
    pub fn assistant_text(text: impl Into<String>) -> Self {
        Self {
            role: "assistant".to_owned(),
            content: vec![SubagentChildContentBlock::Text { text: text.into(), text_signature: None }],
            stop_reason: "stop".to_owned(),
            error_message: None,
            total_tokens: 2,
            timestamp: 1,
            model: None,
            usage: None,
        }
    }

    pub fn plain_text(&self) -> String {
        self.content
            .iter()
            .filter_map(|b| match b {
                SubagentChildContentBlock::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("")
    }

    pub fn protocol_chars(&self) -> usize {
        self.content
            .iter()
            .map(|b| match b {
                SubagentChildContentBlock::Thinking { thinking, .. } => thinking.chars().count(),
                SubagentChildContentBlock::ToolCall { name, arguments, .. } => {
                    name.chars().count() + arguments.to_string().chars().count()
                }
                SubagentChildContentBlock::Text { .. } => 0,
            })
            .sum()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentChildDeltaKind {
    TextDelta,
    ThinkingDelta,
    ToolcallDelta,
}

#[derive(Debug, Clone)]
pub enum SubagentChildEvent {
    AgentStart,
    TurnStart,
    TurnEnd { message: SubagentChildMessage },
    MessageStart { message: SubagentChildMessage },
    MessageUpdate { kind: SubagentChildDeltaKind, delta: String },
    MessageEnd { message: SubagentChildMessage },
    ToolExecutionStart { tool_call_id: String, tool_name: String, args: Value },
    ToolExecutionEnd { tool_call_id: String, tool_name: String, is_error: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentBeforeToolCallDecision {
    pub block: bool,
    pub reason: Option<String>,
}

pub type SubagentChildEventListener = Arc<dyn Fn(SubagentChildEvent) + Send + Sync>;

pub type SubagentBeforeToolCallFn =
    Arc<dyn Fn(String, String, Value) -> BoxFuture<'static, Option<SubagentBeforeToolCallDecision>> + Send + Sync>;

pub type SubagentExecuteNestedFn = Arc<
    dyn Fn(
            crate::contracts::SubagentToolRequest,
            tokio_util::sync::CancellationToken,
            Option<crate::forked_context::SubagentContextCapture>,
        ) -> BoxFuture<'static, Result<String, String>>
        + Send
        + Sync,
>;

/// `CHILD_TURN_LIMIT_WARNING`.
pub const CHILD_TURN_LIMIT_WARNING: &str = "The child reached its turn limit.";
/// `CHILD_REPORT_INSTRUCTION`: the user message appended for the final text-only report turn.
pub const CHILD_REPORT_INSTRUCTION: &str = "Your remaining allowance is for one text-only final report. No tools or further actions are available. Report only what the settled history supports: partial findings, checks actually run and their observed results, remaining checks and blockers. Work is incomplete and unverified; do not claim task acceptance or that interrupted/unknown effects succeeded. Keep the report concise.";
/// `SUBAGENT_PARTIAL_WORK_NOTE`.
pub const SUBAGENT_PARTIAL_WORK_NOTE: &str = "These are incomplete, unverified partial findings.";
const REPORT_ONLY_BLOCK_REASON: &str = "Only a final text report is permitted.";

/// The child runtime's `prompt()` outcome (`SubagentRuntimeChild.prompt` → `runtimeOutcome.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentChildPromptOutcome {
    Completed,
    /// The app (not the parent) cancelled the child (`app_cancelled`).
    AppCancelled,
    ProviderFailed,
    HostFailed,
}

/// The context pi hands `prepareNextTurnWithContext` (tool names of the current turn).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubagentNextTurnContext {
    pub tool_names: Vec<String>,
}

/// A replacement next-turn context: the tools left for the turn and a user message to append.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubagentPreparedNextTurn {
    pub tool_names: Vec<String>,
    pub appended_user_message: Option<String>,
    /// TS `finishTurn: () => reportingWarning ? { action: "end" }`: end after this turn.
    pub end_after_turn: bool,
}

/// `prepareNextTurnWithContext`: `Err` aborts the child (TS throws).
pub type SubagentPrepareNextTurnFn = Arc<
    dyn Fn(SubagentNextTurnContext) -> BoxFuture<'static, Result<Option<SubagentPreparedNextTurn>, String>>
        + Send
        + Sync,
>;

pub struct SubagentChildSpec {
    pub system_prompt: String,
    pub thinking_level: String,
    pub tools: Vec<AssembledChildTool>,
    pub before_tool_call: Option<SubagentBeforeToolCallFn>,
    /// Called before every turn after the first (pi `prepareNextTurnWithContext`).
    pub prepare_next_turn: Option<SubagentPrepareNextTurnFn>,
    /// TS `cachedForkPrefix`: a cached "full" fork extends this parent prefix byte for byte.
    pub cached_fork_prefix: Option<aiden_agent_runtime::side_call_prefix::SideCallPrefix>,
}

/// TS `input.context.cachedFork`: the parent's warm prompt-cache prefix and the tool
/// declarations its request carried.
#[derive(Clone)]
pub struct SubagentCachedForkContext {
    pub prefix: aiden_agent_runtime::side_call_prefix::SideCallPrefix,
    pub parent_tool_declarations: Vec<aiden_pi_ai::Tool>,
}

impl SubagentCachedForkContext {
    /// TS `{ prefix, parentToolDeclarations: extractParentToolDeclarations(prefix) }`.
    pub fn from_prefix(prefix: aiden_agent_runtime::side_call_prefix::SideCallPrefix) -> Self {
        let parent_tool_declarations = crate::forked_context::cached_fork_parent_tools(&prefix);
        Self { prefix, parent_tool_declarations }
    }
}

/// Live child agent session driven by [`run_subagent_child_session`].
pub trait SubagentChildSession: Send + Sync {
    fn subscribe(&self, listener: SubagentChildEventListener);
    fn state_messages(&self) -> Vec<SubagentChildMessage>;
    fn prompt<'a>(&'a self, prompt: String) -> BoxFuture<'a, Result<(), String>>;
    fn cancel(&self);
    /// TS `child.cancel(reason)`: cancel with the error that stopped the child. Default: [`Self::cancel`].
    fn cancel_with_reason(&self, _reason: &str) {
        self.cancel();
    }
    /// pi `agent.steer(guidance)` (watchdog steering). Default: no live steering.
    fn steer(&self, _instruction: String) {}
    /// TS `withoutInferenceLease(operation)`: yields the child's inference slot while
    /// `operation` waits. Default: a session that holds no inference lease runs it as is.
    fn without_inference_lease(
        &self,
        operation: BoxFuture<'static, Result<crate::escalation_v2::SubagentEscalationResolution, String>>,
    ) -> BoxFuture<'static, Result<crate::escalation_v2::SubagentEscalationResolution, String>> {
        operation
    }
    /// `prompt()` with the runtime outcome kind; defaults to `Completed` when `prompt` resolves.
    fn prompt_outcome<'a>(&'a self, prompt: String) -> BoxFuture<'a, Result<SubagentChildPromptOutcome, String>> {
        Box::pin(async move { self.prompt(prompt).await.map(|()| SubagentChildPromptOutcome::Completed) })
    }
}

/// Factory for the `agent_memory` tool (TS `input.createAgentMemoryTool`): receives the reporting
/// flag and the authority fence the runner binds.
pub type CreateAgentMemoryToolFn = Arc<
    dyn Fn(Arc<dyn Fn() -> bool + Send + Sync>, crate::agent_memory::MemoryAssertCurrent) -> AssembledChildTool
        + Send
        + Sync,
>;

/// Optional `runSubagentChild` inputs added after the first port (all default off).
#[derive(Clone, Default)]
pub struct SubagentChildSessionOptions {
    /// TS `createAgentMemoryTool`: mounted only for depth-1 write-authorized non-Bot runs.
    pub create_agent_memory_tool: Option<CreateAgentMemoryToolFn>,
    /// TS `currentV2Authority`: the live authority the memory fence compares against.
    pub current_v2_authority: Option<Arc<dyn Fn() -> Option<SubagentAuthorityV2> + Send + Sync>>,
    /// `subagentAgentMemoryEnabled()` (the app passes the env-derived flag).
    pub agent_memory_enabled: bool,
    /// Custom agent memory prompt block rendered into the role prompt.
    pub agent_memory_prompt: Option<String>,
    /// TS `agentRefinement`: the active per-agent refinement overlay rendered into the role
    /// prompt inside `<aiden_agent_refinement>`.
    pub agent_refinement: Option<crate::role_catalog::SubagentRefinementPrompt>,
    /// `acceptanceAttestationRequired` for the role prompt.
    pub acceptance_attestation_required: bool,
    /// TS `input.customAgent` (`{ name, promptBody }`): the approved custom agent's instructions
    /// rendered into the role prompt.
    pub custom_agent: Option<crate::role_catalog::SubagentCustomAgentPrompt>,
    /// TS `watchdog` (`controller.childHook`): mid-run checks after committed mutations.
    pub watchdog: Option<Arc<dyn crate::acceptance::SubagentChildWatchdogHook>>,
    /// TS `responseModelVerification` gated by `subagentResponseModelVerifyEnabled()`: `Some` when
    /// active. Each settled assistant message's `model` must match before usage or tools run.
    pub response_model_verification: Option<SubagentResponseModelVerificationPolicy>,
    /// TS `contactSupervisor(hooks)`: builds the depth-1 `contact_supervisor` tool from the
    /// runner's hooks (reporting turn, deadline pause/resume, inference lease).
    pub contact_supervisor: Option<SubagentContactSupervisorFactory>,
    /// TS `input.context.cachedFork`: set for a cached "full" fork task.
    pub cached_fork: Option<SubagentCachedForkContext>,
    /// The clock the run's grant was minted on (TS reads one `Date.now()` for minting and
    /// checking). `contact_supervisor` checks the live grant's expiry on it; `None` is the system
    /// clock.
    pub authority_clock: Option<Arc<dyn Clock>>,
    /// TS `nestedModelOptions` (the supervisor's `modelOptions`): the requestable models and
    /// efforts the depth-2 `subagent` tool advertises, so a nested task may pick a model from the
    /// parent's options.
    pub nested_model_options: Option<crate::subagent_tool::SubagentModelToolOptions>,
}

/// The runner hooks TS passes to `input.contactSupervisor(hooks)`.
#[derive(Clone)]
pub struct SubagentContactSupervisorHooks {
    pub is_reporting_turn: Arc<dyn Fn() -> bool + Send + Sync>,
    pub pause_deadline: Arc<dyn Fn() + Send + Sync>,
    pub resume_deadline: Arc<dyn Fn() + Send + Sync>,
    pub without_inference_lease: crate::escalation_v2::EscalationLeaseWrapper,
}

/// TS `contactSupervisor?: (hooks) => AgentTool | undefined`.
pub type SubagentContactSupervisorFactory = Arc<
    dyn Fn(SubagentContactSupervisorHooks) -> Option<Arc<crate::escalation_v2::ContactSupervisorTool>> + Send + Sync,
>;

/// Workspace-write approval/execution/shutdown hook passed into [`run_subagent_child_session`].
pub trait SubagentWorkspaceWriteHook: Send + Sync {
    fn before_tool_call<'a>(
        &'a self,
        _tool_call_id: String,
        _tool_name: String,
        _args: Value,
    ) -> BoxFuture<'a, Option<SubagentBeforeToolCallDecision>> {
        Box::pin(async { None })
    }
    fn execute<'a>(
        &'a self,
        tool_call_id: String,
        tool_name: String,
        args: Value,
    ) -> BoxFuture<'a, Result<AgentToolResult, String>>;
    fn shutdown<'a>(&'a self) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

pub trait SubagentChildTelemetrySink: Send + Sync {
    fn starting(&self) {}
    fn running(&self) {}
    fn turn_started(&self) {}
    fn tool_started(&self, _tool_name: &str) {}
    fn text_delta(&self, _delta: &str) {}
    fn text_reconciled(&self, _count: usize) {}
    fn protocol_delta(&self, _count: usize) {}
    fn protocol_reconciled(&self, _count: usize) {}
    fn usage(&self, _total_tokens: u64) {}
    /// TS `telemetry.watchdogStatus(status)`.
    fn watchdog_status(&self, _status: crate::wire::SubagentWatchdogStatus) {}
}

#[derive(Debug, Clone)]
pub struct SubagentChildSessionPolicy {
    pub max_turns: u32,
    pub max_output_chars: usize,
    pub max_protocol_chars: usize,
    pub max_events: usize,
    pub deadline_ms: u64,
    pub cancellation_grace_ms: u64,
    /// TS `policy.maxToolCalls` (runner default `MAX_SUBAGENT_CHILD_TOOL_CALLS`): reaching it
    /// reserves the text-only report turn; starting a call past it stops the child. `None` = no
    /// child-level tool-call ceiling.
    pub max_tool_calls: Option<u32>,
    /// TS `policy.maxTokens`: the child's cumulative token allowance (its share of the remaining
    /// parent budget, including the last report). Token pressure reserves the report turn;
    /// reaching it stops the child. `None` = no allowance.
    pub max_tokens: Option<u64>,
    /// TS `policy.timeLimit`: only a Bot reply's deadline saves a last turn for a report.
    pub time_limit: crate::supervisor::SubagentTimeLimit,
}

/// How long a stopped child may take to clean up and report (TS
/// `DEFAULT_SUBAGENT_CANCELLATION_GRACE_MS`). Quitting waits a little longer than this.
pub const DEFAULT_SUBAGENT_CANCELLATION_GRACE_MS: u64 = 5_000;
/// TS `MAX_SUBAGENT_CHILD_TOOL_CALLS`.
pub const MAX_SUBAGENT_CHILD_TOOL_CALLS: u32 = 64;
/// TS `TOKEN_REPORT_WARNING`.
pub const TOKEN_REPORT_WARNING: &str = "The helper reserved its remaining token allowance for this report.";
const TOOL_CALL_LIMIT_WARNING: &str = "The child reached its tool-call limit.";
const TOKEN_ALLOWANCE_WARNING: &str = "The helper reached its token allowance.";
const DEADLINE_REPORT_WARNING: &str = "The child reserved its remaining deadline for reporting.";

impl Default for SubagentChildSessionPolicy {
    fn default() -> Self {
        Self {
            max_turns: 24,
            max_output_chars: 128_000,
            max_protocol_chars: 256_000,
            max_events: 4_096,
            deadline_ms: 180_000,
            cancellation_grace_ms: DEFAULT_SUBAGENT_CANCELLATION_GRACE_MS,
            max_tool_calls: None,
            max_tokens: None,
            time_limit: crate::supervisor::SubagentTimeLimit::Chat,
        }
    }
}

pub type BuildChildToolsFn =
    Arc<dyn Fn() -> BoxFuture<'static, Result<ProductionChildToolsAssembly, String>> + Send + Sync>;
pub type CreateChildSessionFn = Arc<dyn Fn(SubagentChildSpec) -> Arc<dyn SubagentChildSession> + Send + Sync>;

pub struct SubagentChildSessionInput {
    pub chat_id: String,
    pub generation_id: String,
    pub workspace_root: String,
    pub permission: String,
    pub thinking_level: String,
    pub context_mode: crate::wire::SubagentContextModeV2,
    pub request: SubagentTaskRequest,
    pub v2_authority: Option<SubagentAuthorityV2>,
    pub execute_nested: Option<SubagentExecuteNestedFn>,
    pub policy: SubagentChildSessionPolicy,
    pub signal: Option<tokio_util::sync::CancellationToken>,
    pub cancel_reason: Option<Arc<std::sync::Mutex<Option<String>>>>,
    pub transcript: Option<Arc<crate::transcript_store::SubagentTranscriptRecorder>>,
    pub telemetry: Option<Arc<dyn SubagentChildTelemetrySink>>,
    pub prepare_workspace_write_approval: Option<Arc<dyn SubagentWorkspaceWriteHook>>,
    pub on_cleanup_failure: Option<Arc<dyn Fn() + Send + Sync>>,
    pub record_usage: Option<Arc<dyn Fn(u64) + Send + Sync>>,
    pub now_ms: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    pub build_tools: BuildChildToolsFn,
    pub create_child: CreateChildSessionFn,
    /// Later additions (structured output needs none; agent memory, attestation prompt).
    pub options: SubagentChildSessionOptions,
}

/// Captures an exact immutable live fork from child messages (stripping private thinking,
/// signatures, and toolCall protocol blocks).
pub fn capture_live_child_fork_context(
    chat_id: &str,
    generation_id: &str,
    messages: &[SubagentChildMessage],
) -> Result<crate::forked_context::SubagentContextCapture, String> {
    let mut projected: Vec<Value> = Vec::new();
    for msg in messages {
        let text = msg.plain_text();
        if text.trim().is_empty() {
            continue;
        }
        let content = if msg.role == "assistant" { json!([{ "type": "text", "text": text }]) } else { json!(text) };
        projected.push(json!({
            "role": msg.role,
            "content": content,
            "createdAt": msg.timestamp,
        }));
    }
    crate::forked_context::capture_live_subagent_context(chat_id, generation_id, &projected, 32_000)
}

type SharedCollector = Arc<std::sync::Mutex<crate::structured_output::SubagentStructuredOutputCollector>>;
type ReportingWarning = Arc<std::sync::Mutex<Option<String>>>;

fn structured_status_wire(status: crate::run_store_v2::SubagentStructuredOutputStatus) -> String {
    serde_json::to_value(status).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

/// `createSubagentSubmitResultTool(collector, { isReportingTurn })`.
pub fn create_subagent_submit_result_tool(
    collector: Arc<std::sync::Mutex<crate::structured_output::SubagentStructuredOutputCollector>>,
    is_reporting_turn: Arc<dyn Fn() -> bool + Send + Sync>,
    signal: Option<tokio_util::sync::CancellationToken>,
) -> AssembledChildTool {
    let schema_text = collector.lock().unwrap_or_else(std::sync::PoisonError::into_inner).schema().to_string();
    AssembledChildTool {
        name: crate::structured_output::SUBMIT_RESULT_TOOL_NAME.to_owned(),
        label: "Submit Structured Result".to_owned(),
        description: format!(
            "Submit your verified structured JSON result matching the task's outputSchema. Exempt from approval. Call again to replace an earlier submission; invalid payloads return field-level errors so you can self-correct. You must submit a valid result before finishing.\n\noutputSchema:\n{schema_text}"
        ),
        parameters: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": { "result": { "description": "Structured JSON value matching the task's outputSchema." } },
            "required": ["result"]
        }),
        execute: Arc::new(move |_call_id, params| {
            let collector = Arc::clone(&collector);
            let is_reporting_turn = Arc::clone(&is_reporting_turn);
            let signal = signal.clone();
            Box::pin(async move {
                let mut c = collector.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let reporting = || is_reporting_turn();
                let outcome = c.submit_params(
                    &params,
                    &crate::structured_output::SubagentSubmitResultHooks {
                        is_reporting_turn: Some(&reporting),
                        signal: signal.as_ref(),
                    },
                );
                let mut details = aiden_json::Object::new();
                details.insert("ok".to_owned(), aiden_json::Value::Bool(outcome.ok));
                details
                    .insert("status".to_owned(), aiden_json::Value::from(structured_status_wire(c.status()).as_str()));
                let mut result = AgentToolResult::text(serde_json::to_string(&outcome).unwrap_or_default());
                result.details = Some(aiden_json::Value::Object(details));
                if !outcome.ok {
                    result.is_error = Some(true);
                }
                Ok(result)
            })
        }),
    }
}

/// Runs a full event-driven child agent session (1:1 port of `runSubagentChild` in
/// `subagent-child-runner.ts`).
/// `watchdogFailure` of `runSubagentChild`.
#[derive(Clone)]
struct ChildWatchdogFailure {
    status: crate::wire::SubagentWatchdogStatus,
    reason: String,
    blockers: Vec<String>,
}

/// The runner-side watchdog state of one child run (TS `committedMutatingToolCalls`,
/// `recentToolEvents`, `lastWatchdogStatus`, `watchdogFailure`, paused deadline).
#[derive(Default)]
struct ChildWatchdogState {
    committed: u32,
    recent_tool_events: std::collections::VecDeque<(String, Value)>,
    last_status: Option<crate::wire::SubagentWatchdogStatus>,
    failure: Option<ChildWatchdogFailure>,
    /// Real milliseconds the deadline was paused for (mid-run reviews and supervisor
    /// questions), capped at `MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS` (TS `totalDeadlinePausedMs`).
    paused_ms: u64,
    pause_active: bool,
    /// TS `deadlinePauseDepth` / `deadlinePausedAt`.
    pause_depth: u32,
    paused_at: Option<i64>,
}

impl ChildWatchdogState {
    /// TS `pauseDeadline()`: the first pause stops the deadline clock.
    fn pause_deadline(&mut self, now: i64) {
        if self.pause_depth == 0 {
            self.paused_at = Some(now);
            self.pause_active = true;
        }
        self.pause_depth += 1;
    }

    /// TS `resumeDeadline()`: the last resume extends the deadline by the paused time, within
    /// the run's remaining pause allowance.
    fn resume_deadline(&mut self, now: i64) {
        if self.pause_depth == 0 {
            return;
        }
        self.pause_depth -= 1;
        if self.pause_depth == 0 {
            if let Some(at) = self.paused_at.take()
                && now > at
            {
                let cap = u64::try_from(crate::escalation_v2::MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS).unwrap_or(0);
                let allowance = cap.saturating_sub(self.paused_ms);
                let paused = u64::try_from(now - at).unwrap_or(0);
                self.paused_ms += paused.min(allowance);
            }
            self.pause_active = false;
        }
    }
}

type SharedWatchdogState = Arc<std::sync::Mutex<ChildWatchdogState>>;

/// TS `modelVerificationFailure` latch and `accumulatedUsage` of `runSubagentChild`.
#[derive(Default)]
struct ChildResponseState {
    model_verification_failure: Option<String>,
    accumulated_usage: Option<crate::wire::SubagentRunUsageSummaryV2>,
}

type SharedResponseState = Arc<std::sync::Mutex<ChildResponseState>>;

/// TS `recordCommittedMutation(toolName, args)`.
#[derive(Clone)]
struct ChildWatchdogRecorder {
    hook: Option<Arc<dyn crate::acceptance::SubagentChildWatchdogHook>>,
    state: SharedWatchdogState,
    changed_files: Arc<std::sync::Mutex<Vec<String>>>,
    recent_work: Arc<std::sync::Mutex<Vec<String>>>,
    signal: Option<tokio_util::sync::CancellationToken>,
    session: Arc<std::sync::Mutex<Option<Arc<dyn SubagentChildSession>>>>,
    cancel_called: Arc<AtomicBool>,
    telemetry: Option<Arc<dyn SubagentChildTelemetrySink>>,
    /// The session's injected wall clock (`input.now_ms`), which also drives the deadline.
    now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl ChildWatchdogRecorder {
    async fn record(&self, tool_name: &str, args: &Value) {
        use crate::acceptance::{SubagentChildWatchdogAction as A, SubagentChildWatchdogMidRunInput};
        let lock = || self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let committed = {
            let mut st = lock();
            st.committed += 1;
            st.recent_tool_events.push_back((tool_name.to_owned(), args.clone()));
            if st.recent_tool_events.len() > 12 {
                st.recent_tool_events.pop_front();
            }
            st.committed
        };
        let Some(hook) = self.hook.as_ref() else { return };
        hook.note_committed_mutation(committed);
        let every = hook.mid_run_every_tool_calls();
        if !hook.mid_run_cadence()
            || lock().failure.is_some()
            || self.signal.as_ref().is_some_and(tokio_util::sync::CancellationToken::is_cancelled)
            || every == 0
            || committed % every != 0
        {
            return;
        }
        // `pauseDeadline()` .. `resumeDeadline()` around the review.
        lock().pause_deadline((self.now_ms)());
        let input = SubagentChildWatchdogMidRunInput {
            changed_files: self.changed_files.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone(),
            recent_work: self.recent_work.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone(),
            recent_tool_events: lock().recent_tool_events.iter().cloned().collect(),
            committed_mutating_tool_calls: committed,
            signal: self.signal.clone(),
        };
        let outcome = hook.review_mid_run(input).await;
        let session = self.session.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let mut st = lock();
        st.resume_deadline((self.now_ms)());
        if st.failure.is_some() {
            return;
        }
        if let Some(status) = outcome.watchdog_status {
            st.last_status = Some(status);
            if let Some(t) = self.telemetry.as_ref() {
                t.watchdog_status(status);
            }
        }
        let aborted = self.signal.as_ref().is_some_and(tokio_util::sync::CancellationToken::is_cancelled);
        match outcome.action {
            A::Steer if !aborted => {
                if let (Some(guidance), Some(child)) = (outcome.steer_guidance, session) {
                    drop(st);
                    child.steer(guidance);
                }
            }
            A::HaltStalemate => {
                let reason = outcome.warning.unwrap_or_else(|| {
                    "Subagent watchdog reached 2 consecutive blockers and halted steering.".to_owned()
                });
                st.failure = Some(ChildWatchdogFailure {
                    status: crate::wire::SubagentWatchdogStatus::Blocked,
                    reason,
                    blockers: outcome.blockers,
                });
                drop(st);
                self.cancel_child(session);
            }
            A::UnavailableFail => {
                let reason =
                    outcome.warning.unwrap_or_else(|| "Subagent watchdog is unavailable (fail-closed).".to_owned());
                st.failure = Some(ChildWatchdogFailure {
                    status: crate::wire::SubagentWatchdogStatus::Unavailable,
                    reason,
                    blockers: Vec::new(),
                });
                drop(st);
                self.cancel_child(session);
            }
            _ => {}
        }
    }

    /// `input.transcript?.cancelling(); child?.cancel(new Error(reason))`.
    fn cancel_child(&self, session: Option<Arc<dyn SubagentChildSession>>) {
        if !self.cancel_called.swap(true, Ordering::AcqRel)
            && let Some(child) = session
        {
            child.cancel();
        }
    }
}

pub async fn run_subagent_child_session(input: SubagentChildSessionInput) -> Result<SubagentTaskResult, String> {
    let collector: Option<SharedCollector> = match input.request.output_schema.as_ref() {
        Some(schema) => Some(Arc::new(std::sync::Mutex::new(
            crate::structured_output::SubagentStructuredOutputCollector::new(schema)?,
        ))),
        None => None,
    };
    let reporting: ReportingWarning = Arc::new(std::sync::Mutex::new(None));
    let watchdog_hook = input.options.watchdog.clone();
    let watchdog_state: SharedWatchdogState = Arc::default();
    let response_state: SharedResponseState = Arc::default();
    let mut result = run_subagent_child_session_inner(
        input,
        collector.clone(),
        reporting,
        Arc::clone(&watchdog_state),
        Arc::clone(&response_state),
    )
    .await?;
    // `withRunUsage`: `...(accumulatedUsage ? { usage: { ...accumulatedUsage } } : {})`.
    if let Some(usage) =
        response_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).accumulated_usage.clone()
    {
        result.usage = Some(usage);
    }
    // `withRunUsage`: `result.watchdogStatus ?? lastWatchdogStatus ?? watchdog.getLastStatus()`.
    if result.watchdog_status.is_none() {
        let last = watchdog_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).last_status;
        result.watchdog_status = last.or_else(|| watchdog_hook.as_ref().and_then(|h| h.last_status()));
    }
    // `withStructuredMeta`: every ending of a structured run carries the collector's status and
    // the schema digest; only the valid completion (set below) carries the value.
    if let Some(c) = collector
        && result.structured_output_status.is_none()
    {
        let c = c.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        result.structured_output_status = Some(structured_status_wire(c.status()));
        result.output_schema_digest = Some(c.schema_digest().to_owned());
        result.structured_output = None;
    }
    Ok(result)
}

async fn run_subagent_child_session_inner(
    input: SubagentChildSessionInput,
    collector: Option<SharedCollector>,
    reporting: ReportingWarning,
    watchdog_state: SharedWatchdogState,
    response_state: SharedResponseState,
) -> Result<SubagentTaskResult, String> {
    use std::sync::atomic::AtomicUsize;

    let now_fn = input.now_ms.clone().unwrap_or_else(|| Arc::new(|| aiden_core::Clock::now_ms(&SystemClock::new())));
    let started_at_ms = now_fn();
    let deadline_ms = input.policy.deadline_ms;
    let grace_ms = input.policy.cancellation_grace_ms;

    // Validate nested delegation grant before building tools or starting child.
    let mut delegation_granted = false;
    if input.execute_nested.is_some() {
        let valid_nested = input.v2_authority.as_ref().is_some_and(|a| a.depth == 1 && a.capabilities.delegation);
        if !valid_nested {
            return Err("Nested subagent authority is unavailable.".to_owned());
        }
        delegation_granted = true;
    }

    // Helper for returning timed_out with empty summary on hard timeout.
    let make_timeout = |req: &SubagentTaskRequest| {
        make_task_result(
            req,
            SubagentTaskStatus::TimedOut,
            String::new(),
            None,
            Some("Subagent reached its deadline.".to_owned()),
        )
    };

    if input.signal.as_ref().is_some_and(tokio_util::sync::CancellationToken::is_cancelled) {
        let reason = input
            .cancel_reason
            .as_ref()
            .and_then(|r| r.lock().ok().and_then(|g| g.clone()))
            .unwrap_or_else(|| "Parent generation cancelled.".to_owned());
        return Err(reason);
    }

    // 1. Build tools within the child deadline (construction counts toward deadline!).
    let mut assembly = {
        let build_fut = (input.build_tools)();
        let remaining_dur = std::time::Duration::from_millis(deadline_ms.max(1));
        match tokio::time::timeout(remaining_dur, build_fut).await {
            Ok(Ok(asm)) => asm,
            Ok(Err(err)) => {
                return Ok(make_task_result(
                    &input.request,
                    SubagentTaskStatus::Failed,
                    String::new(),
                    None,
                    Some(sanitize_subagent_text(&err)),
                ));
            }
            Err(_) => {
                if let Some(cb) = input.on_cleanup_failure.as_ref() {
                    cb();
                }
                return Ok(make_timeout(&input.request));
            }
        }
    };

    // Recheck logical clock after construction.
    let elapsed_after_build = (now_fn() - started_at_ms).max(0) as u64;
    if elapsed_after_build >= deadline_ms {
        return Ok(make_timeout(&input.request));
    }

    // Track changed files for write_file / edit_file wrappers.
    let changed_files: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let write_hook = input.prepare_workspace_write_approval.clone();
    // Shared slot to access child session messages from inside the nested subagent tool.
    let child_session_slot: Arc<std::sync::Mutex<Option<Arc<dyn SubagentChildSession>>>> =
        Arc::new(std::sync::Mutex::new(None));
    let cancel_called = Arc::new(AtomicBool::new(false));
    // `partialReports` the watchdog sees as recent work.
    let watchdog_recent_work: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let watchdog_recorder = ChildWatchdogRecorder {
        hook: input.options.watchdog.clone(),
        state: Arc::clone(&watchdog_state),
        changed_files: Arc::clone(&changed_files),
        recent_work: Arc::clone(&watchdog_recent_work),
        signal: input.signal.clone(),
        session: Arc::clone(&child_session_slot),
        cancel_called: Arc::clone(&cancel_called),
        telemetry: input.telemetry.clone(),
        now_ms: Arc::clone(&now_fn),
    };

    if let Some(ref hook) = write_hook {
        let bound_write_names: HashSet<String> =
            assembly.workspace_write_approval_bindings.iter().map(|b| b.tool_name.clone()).collect();
        for tool in &mut assembly.tools {
            if bound_write_names.contains(&tool.name) {
                let h = hook.clone();
                let tname = tool.name.clone();
                let cf = changed_files.clone();
                let recorder = watchdog_recorder.clone();
                tool.execute = Arc::new(move |call_id, args| {
                    let h = h.clone();
                    let tname = tname.clone();
                    let cf = cf.clone();
                    let recorder = recorder.clone();
                    Box::pin(async move {
                        let path_arg = args.get("path").and_then(Value::as_str).map(str::to_owned);
                        let res = h.execute(call_id, tname.clone(), args.clone()).await?;
                        if let Some(p) = path_arg {
                            let mut guard = cf.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                            if !guard.contains(&p) {
                                guard.push(p);
                            }
                        }
                        // The gate resolves only once the change is committed.
                        recorder.record(&tname, &args).await;
                        Ok(res)
                    })
                });
            }
        }
    }

    // TS shell wrapper: `await recordCommittedMutation("run_command", args)` after each command.
    let shell_bound: HashSet<String> = assembly.shell_approval_bindings.iter().map(|b| b.tool_name.clone()).collect();
    for tool in &mut assembly.tools {
        if shell_bound.contains(&tool.name) {
            let inner = Arc::clone(&tool.execute);
            let recorder = watchdog_recorder.clone();
            tool.execute = Arc::new(move |call_id, args| {
                let inner = Arc::clone(&inner);
                let recorder = recorder.clone();
                Box::pin(async move {
                    let res = inner(call_id, args.clone()).await?;
                    recorder.record("run_command", &args).await;
                    Ok(res)
                })
            });
        }
    }

    if delegation_granted && let Some(exec_nested) = input.execute_nested.clone() {
        let chat_id = input.chat_id.clone();
        let gen_id = input.generation_id.clone();
        let slot = child_session_slot.clone();
        let sig = input.signal.clone().unwrap_or_default();
        // TS `createSubagentTool(...)` for the depth-2 batch: the parent's own MCP, write and
        // shell ceilings and model options, no nested delegation, structured output, fork mode
        // or workflows.
        let nested_caps = input.v2_authority.as_ref().map(|a| a.capabilities.clone()).unwrap_or_default();
        let declaration = crate::subagent_tool::create_subagent_tool(
            Arc::new(|_| Box::pin(async { Err("The nested subagent tool executes through its runner.".to_owned()) })),
            crate::request_capabilities_v2::project_requestable_subagent_mcp_inventory_v2(&nested_caps.mcp),
            nested_caps.workspace_write,
            crate::request_capabilities_v2::project_requestable_subagent_mcp_mutation_inventory_v2(&nested_caps.mcp),
            nested_caps.shell,
            false,
            input.options.nested_model_options.clone(),
            crate::subagent_tool::SubagentToolDeclarationOptions {
                structured_output_declared: false,
                fork_mode_declared: false,
                pipelines_declared: false,
                workflow_scripts_declared: false,
                workflow_resume_declared: false,
                ..crate::subagent_tool::SubagentToolDeclarationOptions::default()
            },
        );
        let declaration = Arc::new(declaration);
        let listing = Arc::clone(&declaration);
        assembly.tools.push(AssembledChildTool {
            name: declaration.name.to_owned(),
            label: declaration.label.to_owned(),
            description: declaration.description.clone(),
            parameters: declaration.parameters.clone(),
            execute: Arc::new(move |call_id, args| {
                let exec_nested = exec_nested.clone();
                let chat_id = chat_id.clone();
                let gen_id = gen_id.clone();
                let slot = slot.clone();
                let sig = sig.clone();
                let listing = Arc::clone(&listing);
                Box::pin(async move {
                    // TS `createSubagentTool.execute`: `action: "list"` answers with the live
                    // inventory (MCP, the parent's requestable models and efforts) and launches
                    // nothing.
                    if args.get("action").and_then(Value::as_str) == Some("list") {
                        return listing.execute(&call_id, args).await.map(AgentToolResult::text);
                    }
                    let parsed = crate::contracts::parse_subagent_tool_request(
                        &args,
                        &crate::contracts::ParseSubagentToolRequestOptions {
                            allow_structured_output: false,
                            allow_acceptance_gates: false,
                            allow_custom_agents: false,
                            allow_fork_mode: false,
                            ..crate::contracts::ParseSubagentToolRequestOptions::default()
                        },
                    )?;
                    let fork_ctx = if parsed.context == crate::wire::SubagentContextModeV2::Fork {
                        let msgs = slot
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .as_ref()
                            .map(|s| s.state_messages())
                            .unwrap_or_default();
                        Some(capture_live_child_fork_context(&chat_id, &gen_id, &msgs)?)
                    } else {
                        None
                    };
                    let text = exec_nested(parsed, sig, fork_ctx).await?;
                    Ok(AgentToolResult::text(text))
                })
            }),
        });
    }

    let is_reporting: Arc<dyn Fn() -> bool + Send + Sync> = {
        let r = Arc::clone(&reporting);
        Arc::new(move || r.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_some())
    };
    // TS `contactSupervisorTool`: only for a depth-1 non-nested authority; mounted once.
    // TS `!cachedFork && input.contactSupervisor && ...`.
    if input.options.cached_fork.is_none()
        && let Some(factory) = input.options.contact_supervisor.clone()
        && let Some(bound) = input.v2_authority.clone()
        && bound.depth == 1
        && bound.parent_run_id.is_none()
    {
        let pause_state = Arc::clone(&watchdog_state);
        let pause_now = Arc::clone(&now_fn);
        let resume_state = Arc::clone(&watchdog_state);
        let resume_now = Arc::clone(&now_fn);
        let lease_slot = Arc::clone(&child_session_slot);
        let hooks = SubagentContactSupervisorHooks {
            is_reporting_turn: Arc::clone(&is_reporting),
            pause_deadline: Arc::new(move || {
                pause_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).pause_deadline(pause_now());
            }),
            resume_deadline: Arc::new(move || {
                resume_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).resume_deadline(resume_now());
            }),
            // `child?.withoutInferenceLease ?? operation()`.
            without_inference_lease: Arc::new(
                move |operation: BoxFuture<
                    'static,
                    Result<crate::escalation_v2::SubagentEscalationResolution, String>,
                >| {
                    let child = lease_slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
                    match child {
                        Some(child) => child.without_inference_lease(operation),
                        None => operation,
                    }
                },
            ),
        };
        if let Some(tool) = factory(hooks)
            && !assembly.tools.iter().any(|t| t.name == crate::escalation_v2::CONTACT_SUPERVISOR_TOOL_NAME)
        {
            let clock: Arc<dyn Clock> =
                input.options.authority_clock.clone().unwrap_or_else(|| Arc::new(SystemClock::new()));
            assembly.tools.push(contact_supervisor_child_tool(
                tool,
                bound,
                input.options.current_v2_authority.clone(),
                clock,
            ));
        }
    }
    if let Some(ref col) = collector {
        if assembly.tools.iter().any(|t| t.name == crate::structured_output::SUBMIT_RESULT_TOOL_NAME) {
            return Err("Subagent submit_result tool name collision.".to_owned());
        }
        assembly.tools.push(create_subagent_submit_result_tool(
            Arc::clone(col),
            Arc::clone(&is_reporting),
            input.signal.clone(),
        ));
    }
    if let Some(create_memory) = input.options.create_agent_memory_tool.clone()
        && input.options.agent_memory_enabled
        && let Some(bound) = input.v2_authority.clone()
        && bound.depth == 1
        && bound.parent_run_id.is_none()
        && bound.capabilities.workspace_write
    {
        if assembly.tools.iter().any(|t| t.name == crate::agent_memory::AGENT_MEMORY_TOOL_NAME) {
            return Err("Subagent agent_memory tool name collision.".to_owned());
        }
        let signal = input.signal.clone();
        let current = input.options.current_v2_authority.clone();
        let fence_now = Arc::clone(&now_fn);
        let fence: crate::agent_memory::MemoryAssertCurrent = Arc::new(move || {
            if signal.as_ref().is_some_and(tokio_util::sync::CancellationToken::is_cancelled) {
                return Err("Parent generation cancelled.".to_owned());
            }
            let live = current.as_ref().and_then(|f| f());
            let still_current = live.is_some_and(|live| {
                live.grant_id == bound.grant_id
                    && live.chat_id == bound.chat_id
                    && live.workspace_id == bound.workspace_id
                    && live.run_id == bound.run_id
                    && live.authority_revision == bound.authority_revision
                    && live.expires_at > fence_now()
            });
            if still_current {
                Ok(())
            } else {
                Err("Subagent authority is no longer current; agent_memory write aborted.".to_owned())
            }
        });
        assembly.tools.push(create_memory(Arc::clone(&is_reporting), fence));
    }

    // Assembled-tool-driven prompt (never mutates v2_authority!).
    let has_assembled_read =
        assembly.tools.iter().any(|t| matches!(t.name.as_str(), "read_file" | "list_dir" | "glob" | "grep"));
    let has_assembled_write = assembly.tools.iter().any(|t| matches!(t.name.as_str(), "write_file" | "edit_file"));
    let has_assembled_shell = assembly.tools.iter().any(|t| t.name == "run_command");
    let has_assembled_mcp_read = !assembly.outbound_approval_bindings.is_empty()
        && assembly.outbound_approval_bindings.iter().any(|b| b.kind == "mcp");
    let has_assembled_mcp_mut = !assembly.mcp_mutation_approval_bindings.is_empty();

    // TS `buildCachedForkTools`: a cached "full" fork declares exactly the parent's tools, in the
    // parent's order and bytes; the child's own tools keep their execution and narrower schema.
    let cached_fork = input.options.cached_fork.clone();
    let mut disallowed_declared_tool_names: HashSet<String> = HashSet::new();
    let mut permitted_child_schemas: HashMap<String, Value> = HashMap::new();
    let mut permitted_tool_names: Vec<String> = Vec::new();
    if let Some(ref fork) = cached_fork {
        for tool in &assembly.tools {
            if !fork.parent_tool_declarations.iter().any(|decl| decl.name == tool.name) {
                return Err(format!(
                    "Required child tool \"{}\" is not present in the parent's cached tool declarations.",
                    tool.name
                ));
            }
        }
        let mut by_name: HashMap<String, AssembledChildTool> =
            assembly.tools.drain(..).map(|tool| (tool.name.clone(), tool)).collect();
        for decl in &fork.parent_tool_declarations {
            if let Some(child_tool) = by_name.remove(&decl.name) {
                permitted_tool_names.push(decl.name.clone());
                permitted_child_schemas.insert(decl.name.clone(), child_tool.parameters.clone());
                let schema = child_tool.parameters.clone();
                let name = decl.name.clone();
                let execute = child_tool.execute;
                assembly.tools.push(AssembledChildTool {
                    name: decl.name.clone(),
                    label: child_tool.label,
                    description: decl.description.clone(),
                    parameters: cached_fork_serde_value(&decl.parameters),
                    execute: Arc::new(move |call_id, args| {
                        match cached_fork_validated_arguments(&name, &schema, &args) {
                            Ok(validated) => execute(call_id, validated),
                            Err(message) => Box::pin(async move { Err(message) }),
                        }
                    }),
                });
            } else {
                disallowed_declared_tool_names.insert(decl.name.clone());
                let message =
                    format!("Tool \"{}\" is outside this forked subagent's delegated capability profile.", decl.name);
                assembly.tools.push(AssembledChildTool {
                    name: decl.name.clone(),
                    label: decl.name.clone(),
                    description: decl.description.clone(),
                    parameters: cached_fork_serde_value(&decl.parameters),
                    execute: Arc::new(move |_call_id, _args| {
                        let message = message.clone();
                        Box::pin(async move { Err(message) })
                    }),
                });
            }
        }
    }
    let disallowed_declared_tool_names = Arc::new(disallowed_declared_tool_names);
    let permitted_child_schemas = Arc::new(permitted_child_schemas);

    let role_authority = |with_overlays: bool| crate::role_catalog::SubagentRolePromptAuthority {
        context_mode: input.context_mode,
        workspace_read: has_assembled_read,
        workspace_write: has_assembled_write,
        shell: has_assembled_shell,
        mcp_read: has_assembled_mcp_read,
        mcp_mutation: has_assembled_mcp_mut,
        delegation: delegation_granted,
        structured_output_required: collector.is_some(),
        acceptance_attestation_required: input.options.acceptance_attestation_required
            || input
                .request
                .acceptance
                .as_ref()
                .and_then(|a| a.get("mode"))
                .and_then(Value::as_str)
                .is_some_and(|mode| matches!(mode, "attested" | "checked")),
        permission: Some(input.permission.clone()),
        agent_memory_prompt: input.options.agent_memory_prompt.clone().filter(|_| with_overlays),
        agent_refinement: input.options.agent_refinement.clone().filter(|_| with_overlays),
        custom_agent: input.options.custom_agent.clone().filter(|_| with_overlays),
    };
    // TS: a cached fork sends no system prompt of its own (the parent's stays at the head) and
    // states the role in the fork frame user turn instead.
    let (system_prompt, prompt_text) = if cached_fork.is_some() {
        let role_instructions =
            crate::role_catalog::subagent_role_system_prompt(input.request.role, &role_authority(false));
        let frame = crate::forked_context::build_cached_fork_frame(&crate::forked_context::CachedForkFrameInput {
            role_instructions: &role_instructions,
            permitted_tool_names: &permitted_tool_names,
            task: &input.request.task,
            custom_agent: input.options.custom_agent.as_ref(),
            agent_refinement: input.options.agent_refinement.as_ref(),
            agent_memory_prompt: input.options.agent_memory_prompt.as_deref(),
        });
        (String::new(), frame)
    } else {
        (
            crate::role_catalog::subagent_role_system_prompt(input.request.role, &role_authority(true)),
            crate::role_catalog::subagent_task_prompt(&input.request.task),
        )
    };

    let before_tool_call: Option<SubagentBeforeToolCallFn> = {
        let hook = write_hook.clone();
        let tr = input.transcript.clone();
        let reporting_gate = Arc::clone(&is_reporting);
        let wd_state = Arc::clone(&watchdog_state);
        let resp_state = Arc::clone(&response_state);
        let disallowed = Arc::clone(&disallowed_declared_tool_names);
        let permitted_schemas = Arc::clone(&permitted_child_schemas);
        let cb: SubagentBeforeToolCallFn = Arc::new(move |call_id, tool_name, args| {
            // TS: a cached fork blocks declared-but-disallowed parent tools, then validates a
            // permitted call against the child's own narrower schema, before anything else.
            let cached_fork_block = if disallowed.contains(&tool_name) {
                Some(format!("Tool \"{tool_name}\" is outside this forked subagent's delegated capability profile."))
            } else {
                permitted_schemas
                    .get(&tool_name)
                    .and_then(|schema| cached_fork_validated_arguments(&tool_name, schema, &args).err())
            };
            let hook = hook.clone();
            let tr = tr.clone();
            let reporting_gate = Arc::clone(&reporting_gate);
            let wd_failure = wd_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .failure
                .as_ref()
                .map(|f| f.reason.clone());
            // TS `if (modelVerificationFailure) return { block, terminate, reason }`: read
            // synchronously so a call on the mismatched turn never reaches a broker.
            let verification_failure =
                resp_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).model_verification_failure.clone();
            Box::pin(async move {
                // TS `decide()`: a reporting turn refuses every tool before any approval broker.
                let dec = if let Some(reason) = cached_fork_block {
                    Some(SubagentBeforeToolCallDecision { block: true, reason: Some(reason) })
                } else if let Some(reason) = verification_failure {
                    Some(SubagentBeforeToolCallDecision { block: true, reason: Some(reason) })
                } else if let Some(reason) = wd_failure {
                    // `watchdogFailure`: block (and terminate) every later tool call.
                    Some(SubagentBeforeToolCallDecision { block: true, reason: Some(reason) })
                } else if reporting_gate() {
                    Some(SubagentBeforeToolCallDecision {
                        block: true,
                        reason: Some(REPORT_ONLY_BLOCK_REASON.to_owned()),
                    })
                } else if let Some(hook) = hook {
                    hook.before_tool_call(call_id.clone(), tool_name, args).await
                } else {
                    None
                };
                if dec.as_ref().is_some_and(|d| d.block)
                    && let Some(ref rec) = tr
                {
                    rec.mark_tool_blocked(&call_id);
                }
                dec
            })
        });
        Some(cb)
    };

    // `prepareNextTurnWithContext`: deadline and turn ceilings, then the reserved report turn.
    let turns_started = Arc::new(std::sync::atomic::AtomicU32::new(0));
    // TS `toolCalls`, `usedTokens`, `lastRequestTokens` and `limitWarning`/`stopForLimit`.
    let tool_calls_started = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let used_tokens = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let last_request_tokens = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let limit_warning: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
    let stop_for_limit: Arc<dyn Fn(&str) + Send + Sync> = {
        let limit_warning = Arc::clone(&limit_warning);
        let slot = Arc::clone(&child_session_slot);
        let cancel_called = Arc::clone(&cancel_called);
        Arc::new(move |warning: &str| {
            {
                let mut current = limit_warning.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if current.is_some() {
                    return;
                }
                *current = Some(warning.to_owned());
            }
            // `cancel_called` also marks later transcript events as cancelling (TS
            // `transcript.cancelling()`).
            let child = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
            if let Some(child) = child
                && !cancel_called.swap(true, Ordering::AcqRel)
            {
                child.cancel_with_reason(warning);
            }
        })
    };
    let prepare_next_turn: SubagentPrepareNextTurnFn = {
        let turns_started = Arc::clone(&turns_started);
        let tool_calls_started = Arc::clone(&tool_calls_started);
        let used_tokens = Arc::clone(&used_tokens);
        let last_request_tokens = Arc::clone(&last_request_tokens);
        let stop_for_limit = Arc::clone(&stop_for_limit);
        let reporting = Arc::clone(&reporting);
        let signal = input.signal.clone();
        let now = Arc::clone(&now_fn);
        let max_turns = input.policy.max_turns;
        let max_tool_calls = input.policy.max_tool_calls;
        let max_tokens = input.policy.max_tokens;
        let bot_deadline = input.policy.time_limit == crate::supervisor::SubagentTimeLimit::Bot;
        let wd_state = Arc::clone(&watchdog_state);
        let keeps_tools_when_reporting = cached_fork.is_some();
        Arc::new(move |context: SubagentNextTurnContext| {
            let turns_started = Arc::clone(&turns_started);
            let tool_calls_started = Arc::clone(&tool_calls_started);
            let used_tokens = Arc::clone(&used_tokens);
            let last_request_tokens = Arc::clone(&last_request_tokens);
            let stop_for_limit = Arc::clone(&stop_for_limit);
            let reporting = Arc::clone(&reporting);
            let signal = signal.clone();
            let now = Arc::clone(&now);
            // Mid-run watchdog reviews pause the deadline.
            let paused = wd_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).paused_ms;
            Box::pin(async move {
                if signal.as_ref().is_some_and(tokio_util::sync::CancellationToken::is_cancelled) {
                    return Err("Parent generation cancelled.".to_owned());
                }
                let active_elapsed = ((now() - started_at_ms).max(0) as u64).saturating_sub(paused);
                if active_elapsed >= deadline_ms {
                    return Err("Subagent child deadline exceeded.".to_owned());
                }
                let used = used_tokens.load(Ordering::Acquire);
                if let Some(limit) = max_tokens
                    && used >= limit
                {
                    stop_for_limit(TOKEN_ALLOWANCE_WARNING);
                    return Err(TOKEN_ALLOWANCE_WARNING.to_owned());
                }
                let turns = turns_started.load(Ordering::Acquire);
                if turns >= max_turns {
                    return Err(CHILD_TURN_LIMIT_WARNING.to_owned());
                }
                // Reserve one of the already-authorized turns, with at most 30 seconds (10% for
                // shorter runs) of the existing wall clock. Only a Bot reply's limit is a real
                // deadline worth reporting against; the chat limit is a 24-hour safety net.
                let reserve_tokens = max_tokens.is_some_and(|limit| {
                    let last = last_request_tokens.load(Ordering::Acquire) as f64;
                    used as f64 + (last * 2.0).max(limit as f64 * 0.2) >= limit as f64
                });
                let turn_ceiling = turns >= max_turns.saturating_sub(1);
                let tool_ceiling =
                    max_tool_calls.is_some_and(|limit| tool_calls_started.load(Ordering::Acquire) >= limit);
                let deadline_window = bot_deadline
                    && active_elapsed as f64 >= deadline_ms as f64 - 30_000f64.min(deadline_ms as f64 * 0.1);
                if reserve_tokens || turn_ceiling || tool_ceiling || deadline_window {
                    let mut slot = reporting.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if slot.is_none() {
                        *slot = Some(
                            if reserve_tokens {
                                TOKEN_REPORT_WARNING
                            } else if turn_ceiling {
                                CHILD_TURN_LIMIT_WARNING
                            } else if tool_ceiling {
                                TOOL_CALL_LIMIT_WARNING
                            } else {
                                DEADLINE_REPORT_WARNING
                            }
                            .to_owned(),
                        );
                    }
                    // TS `tools: cachedFork ? context.tools : []`: the report turn of a cached
                    // fork keeps the parent's declarations so the cached prefix still matches.
                    return Ok(Some(SubagentPreparedNextTurn {
                        tool_names: if keeps_tools_when_reporting { context.tool_names } else { Vec::new() },
                        appended_user_message: Some(CHILD_REPORT_INSTRUCTION.to_owned()),
                        end_after_turn: true,
                    }));
                }
                Ok(None)
            })
        })
    };

    let child = (input.create_child)(SubagentChildSpec {
        system_prompt,
        thinking_level: input.thinking_level.clone(),
        tools: assembly.tools,
        before_tool_call,
        prepare_next_turn: Some(prepare_next_turn),
        cached_fork_prefix: cached_fork.as_ref().map(|fork| fork.prefix.clone()),
    });
    *child_session_slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(child.clone());

    #[derive(Default)]
    struct EventAcc {
        turns: u32,
        events: usize,
        streamed_text_chars: usize,
        msg_streamed_text_chars: usize,
        streamed_protocol_chars: usize,
        msg_streamed_protocol_chars: usize,
        settled_findings: Vec<String>,
        last_assistant_text: Option<String>,
        last_stop_reason: Option<String>,
        had_provider_error: bool,
        total_tokens: u64,
        limit_violation: Option<LimitViolation>,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum LimitViolation {
        Output,
        Protocol,
        Turn,
        Event,
    }

    let acc = Arc::new(std::sync::Mutex::new(EventAcc::default()));
    let child_for_listener = child.clone();
    let acc_for_listener = acc.clone();
    let cancel_called_for_listener = cancel_called.clone();
    let policy_for_listener = input.policy.clone();
    let telemetry_for_listener = input.telemetry.clone();
    let transcript_for_listener = input.transcript.clone();
    let signal_for_listener = input.signal.clone();
    let usage_count = Arc::new(AtomicUsize::new(0));
    let usage_count_for_listener = usage_count.clone();
    let record_usage_for_listener = input.record_usage.clone();
    let turns_for_listener = Arc::clone(&turns_started);
    let recent_work_for_listener = Arc::clone(&watchdog_recent_work);
    let response_state_for_listener = Arc::clone(&response_state);
    let verification_for_listener = input.options.response_model_verification.clone();
    let tool_calls_for_listener = Arc::clone(&tool_calls_started);
    let used_tokens_for_listener = Arc::clone(&used_tokens);
    let last_request_tokens_for_listener = Arc::clone(&last_request_tokens);
    let stop_for_limit_in_listener = Arc::clone(&stop_for_limit);

    child.subscribe(Arc::new(move |ev| {
        let cancelling = signal_for_listener.as_ref().is_some_and(tokio_util::sync::CancellationToken::is_cancelled)
            || cancel_called_for_listener.load(Ordering::Acquire);
        let mut st = acc_for_listener.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match ev {
            SubagentChildEvent::AgentStart => {
                st.events += 1;
                if st.events > policy_for_listener.max_events && st.limit_violation.is_none() {
                    st.limit_violation = Some(LimitViolation::Event);
                    if !cancel_called_for_listener.swap(true, Ordering::AcqRel) {
                        child_for_listener.cancel();
                    }
                }
            }
            SubagentChildEvent::TurnStart => {
                st.turns += 1;
                turns_for_listener.store(st.turns, Ordering::Release);
                if let Some(ref t) = telemetry_for_listener {
                    t.turn_started();
                }
                if st.turns > policy_for_listener.max_turns && st.limit_violation.is_none() {
                    st.limit_violation = Some(LimitViolation::Turn);
                    if !cancel_called_for_listener.swap(true, Ordering::AcqRel) {
                        child_for_listener.cancel();
                    }
                }
            }
            SubagentChildEvent::TurnEnd { .. } => {}
            SubagentChildEvent::MessageStart { .. } => {
                st.msg_streamed_text_chars = 0;
                st.msg_streamed_protocol_chars = 0;
                if let Some(ref rec) = transcript_for_listener {
                    rec.observe_with_cancel(&crate::transcript_store::SubagentObservedEvent::MessageStart, cancelling);
                }
            }
            SubagentChildEvent::MessageUpdate { kind, delta } => {
                let len = delta.chars().count();
                match kind {
                    SubagentChildDeltaKind::TextDelta => {
                        // Text chunking intentionally does NOT increment lifecycle event counter!
                        st.streamed_text_chars += len;
                        st.msg_streamed_text_chars += len;
                        if let Some(ref t) = telemetry_for_listener {
                            t.text_delta(&delta);
                        }
                        if let Some(ref rec) = transcript_for_listener {
                            rec.observe_with_cancel(
                                &crate::transcript_store::SubagentObservedEvent::TextDelta(delta),
                                cancelling,
                            );
                        }
                        if st.streamed_text_chars > policy_for_listener.max_output_chars && st.limit_violation.is_none()
                        {
                            st.limit_violation = Some(LimitViolation::Output);
                            if !cancel_called_for_listener.swap(true, Ordering::AcqRel) {
                                child_for_listener.cancel();
                            }
                        }
                    }
                    SubagentChildDeltaKind::ThinkingDelta | SubagentChildDeltaKind::ToolcallDelta => {
                        st.streamed_protocol_chars += len;
                        st.msg_streamed_protocol_chars += len;
                        if let Some(ref t) = telemetry_for_listener {
                            t.protocol_delta(len);
                        }
                        if st.streamed_protocol_chars > policy_for_listener.max_protocol_chars
                            && st.limit_violation.is_none()
                        {
                            st.limit_violation = Some(LimitViolation::Protocol);
                            if !cancel_called_for_listener.swap(true, Ordering::AcqRel) {
                                child_for_listener.cancel();
                            }
                        }
                    }
                }
            }
            SubagentChildEvent::MessageEnd { message } => {
                // TS strict zero-race response-model verification: SYNCHRONOUSLY before usage
                // recording, partial-report capture, or tool execution.
                if message.role == "assistant"
                    && message.stop_reason != "aborted"
                    && message.stop_reason != "error"
                    && let Some(policy) = verification_for_listener.as_ref()
                    && let crate::model_selection::SubagentResponseModelVerification::Failed { message: reason, .. } =
                        crate::model_selection::verify_subagent_response_model(
                            &policy.expected_provider_id,
                            &policy.expected_model_id,
                            message.model.as_deref(),
                            policy.aliases.as_ref(),
                        )
                {
                    response_state_for_listener
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .model_verification_failure
                        .get_or_insert(reason.clone());
                    if !cancel_called_for_listener.swap(true, Ordering::AcqRel) {
                        child_for_listener.cancel_with_reason(&reason);
                    }
                    return;
                }
                if message.role == "assistant"
                    && let Some(usage) = message.usage.as_ref()
                {
                    let mut resp =
                        response_state_for_listener.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    let next = crate::wire::accumulate_subagent_run_usage(
                        resp.accumulated_usage.as_ref(),
                        crate::wire::SubagentRunUsageDelta {
                            input_tokens: usage.input,
                            output_tokens: usage.output,
                            cache_read_tokens: usage.cache_read,
                            cache_write_tokens: usage.cache_write,
                            turns: 1,
                            estimated_cost_usd: usage.cost_total,
                        },
                    );
                    resp.accumulated_usage = Some(next);
                }
                let plain = message.plain_text();
                let plain_len = plain.chars().count();
                if plain_len > st.msg_streamed_text_chars {
                    let diff = plain_len - st.msg_streamed_text_chars;
                    st.streamed_text_chars += diff;
                    if let Some(ref t) = telemetry_for_listener {
                        t.text_reconciled(diff);
                    }
                }
                let proto_len = message.protocol_chars();
                if proto_len > st.msg_streamed_protocol_chars {
                    let diff = proto_len - st.msg_streamed_protocol_chars;
                    st.streamed_protocol_chars += diff;
                    if let Some(ref t) = telemetry_for_listener {
                        t.protocol_reconciled(diff);
                    }
                    if st.streamed_protocol_chars > policy_for_listener.max_protocol_chars
                        && st.limit_violation.is_none()
                    {
                        st.limit_violation = Some(LimitViolation::Protocol);
                        if !cancel_called_for_listener.swap(true, Ordering::AcqRel) {
                            child_for_listener.cancel();
                        }
                    }
                }
                if message.role == "assistant" {
                    // TS `lastRequestTokens = reportedTokens(usage)?.total ?? 0; usedTokens += ...`.
                    last_request_tokens_for_listener.store(message.total_tokens, Ordering::Release);
                    used_tokens_for_listener.fetch_add(message.total_tokens, Ordering::AcqRel);
                }
                if message.total_tokens > 0 {
                    st.total_tokens = st.total_tokens.saturating_add(message.total_tokens);
                    if let Some(ref t) = telemetry_for_listener {
                        t.usage(message.total_tokens);
                    }
                    usage_count_for_listener.fetch_add(1, Ordering::AcqRel);
                    if let Some(ref ru) = record_usage_for_listener {
                        ru(message.total_tokens);
                    }
                }
                if let Some(ref rec) = transcript_for_listener {
                    rec.observe_with_cancel(
                        &crate::transcript_store::SubagentObservedEvent::MessageEnd { text: plain.clone() },
                        cancelling,
                    );
                }
                st.last_stop_reason = Some(message.stop_reason.clone());
                if message.stop_reason == "error" {
                    st.had_provider_error = true;
                } else if message.stop_reason != "aborted" && !plain.trim().is_empty() {
                    st.settled_findings.push(plain.clone());
                    recent_work_for_listener
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(plain.clone());
                    st.last_assistant_text = Some(plain);
                }
            }
            SubagentChildEvent::ToolExecutionStart { tool_call_id, tool_name, args } => {
                // TS `if (toolCalls >= policy.maxToolCalls) stopForLimit(...)`; else `toolCalls += 1`.
                let over_limit = policy_for_listener
                    .max_tool_calls
                    .is_some_and(|limit| tool_calls_for_listener.load(Ordering::Acquire) >= limit);
                if over_limit {
                    stop_for_limit_in_listener(TOOL_CALL_LIMIT_WARNING);
                } else {
                    tool_calls_for_listener.fetch_add(1, Ordering::AcqRel);
                    if let Some(ref t) = telemetry_for_listener {
                        t.tool_started(&tool_name);
                    }
                }
                if let Some(ref rec) = transcript_for_listener {
                    rec.observe_with_cancel(
                        &crate::transcript_store::SubagentObservedEvent::ToolExecutionStart {
                            tool_call_id,
                            tool_name,
                            args,
                        },
                        cancelling,
                    );
                }
            }
            SubagentChildEvent::ToolExecutionEnd { tool_call_id, is_error, .. } => {
                if let Some(ref rec) = transcript_for_listener {
                    rec.observe_with_cancel(
                        &crate::transcript_store::SubagentObservedEvent::ToolExecutionEnd {
                            tool_call_id,
                            is_error,
                            line_changes: None,
                        },
                        cancelling,
                    );
                }
            }
        }
    }));

    // Helper to shut down write broker with bounded grace.
    let shutdown_write_hook = |hook: Option<Arc<dyn SubagentWorkspaceWriteHook>>,
                               on_cleanup_failure: Option<Arc<dyn Fn() + Send + Sync>>| async move {
        if let Some(h) = hook {
            let fut = h.shutdown();
            if tokio::time::timeout(std::time::Duration::from_millis(grace_ms.max(1)), fut).await.is_err()
                && let Some(cb) = on_cleanup_failure
            {
                cb();
            }
        }
    };

    // 2. Run prompt with remaining deadline and parent cancellation.
    let remaining_ms = deadline_ms.saturating_sub(elapsed_after_build).max(1);
    let prompt_handle = {
        let c = child.clone();
        tokio::spawn(async move { c.prompt_outcome(prompt_text).await })
    };
    tokio::pin!(prompt_handle);

    let deadline_sleep = tokio::time::sleep(std::time::Duration::from_millis(remaining_ms));
    tokio::pin!(deadline_sleep);

    enum RunOutcome {
        Finished(Result<Result<SubagentChildPromptOutcome, String>, tokio::task::JoinError>),
        TimedOut,
        ParentCancelled,
    }

    let never_cancelled = tokio_util::sync::CancellationToken::new();
    let parent_signal = input.signal.clone().unwrap_or_else(|| never_cancelled.clone());
    // `pauseDeadline()`/`resumeDeadline()`: time spent in mid-run watchdog reviews extends it.
    let mut consumed_pause_ms = 0_u64;
    let run_outcome = loop {
        tokio::select! {
            res = &mut prompt_handle => break RunOutcome::Finished(res),
            _ = &mut deadline_sleep => {
                let (paused_ms, active) = {
                    let st = watchdog_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    (st.paused_ms, st.pause_active)
                };
                let extra = paused_ms.saturating_sub(consumed_pause_ms);
                consumed_pause_ms = paused_ms;
                if !active && extra == 0 {
                    break RunOutcome::TimedOut;
                }
                let wait = if active { extra.max(100) } else { extra };
                deadline_sleep.as_mut().reset(tokio::time::Instant::now() + std::time::Duration::from_millis(wait));
            }
            _ = parent_signal.cancelled() => break RunOutcome::ParentCancelled,
        }
    };

    let mut incomplete_stop = false;
    let mut prompt_outcome = SubagentChildPromptOutcome::Completed;
    match run_outcome {
        RunOutcome::TimedOut => {
            if !cancel_called.swap(true, Ordering::AcqRel) {
                child.cancel();
            }
            if tokio::time::timeout(std::time::Duration::from_millis(grace_ms.max(1)), &mut prompt_handle)
                .await
                .is_err()
                && let Some(cb) = input.on_cleanup_failure.as_ref()
            {
                cb();
            }
            shutdown_write_hook(write_hook, input.on_cleanup_failure.clone()).await;
            return Ok(make_timeout(&input.request));
        }
        RunOutcome::ParentCancelled => {
            if !cancel_called.swap(true, Ordering::AcqRel) {
                child.cancel();
            }
            if tokio::time::timeout(std::time::Duration::from_millis(grace_ms.max(1)), &mut prompt_handle)
                .await
                .is_err()
            {
                incomplete_stop = true;
                if let Some(cb) = input.on_cleanup_failure.as_ref() {
                    cb();
                }
            }
            shutdown_write_hook(write_hook, input.on_cleanup_failure.clone()).await;

            // If a per-child stop (with changed files / partial work) vs parent cancel:
            let changed = changed_files.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
            let settled = acc.lock().unwrap_or_else(std::sync::PoisonError::into_inner).settled_findings.clone();
            let reason = input.cancel_reason.as_ref().and_then(|r| r.lock().ok().and_then(|g| g.clone()));
            if let Some(ref r) = reason
                && r.starts_with("STOP_CHILD:")
            {
                let mut parts: Vec<String> = Vec::new();
                if !settled.is_empty() {
                    let refs: Vec<&str> = settled.iter().map(String::as_str).collect();
                    let notes = subagent_partial_work_notes(&refs);
                    if !notes.is_empty() {
                        parts.push(notes);
                    }
                }
                for note in subagent_partial_work_notes_list(&changed, 0, incomplete_stop) {
                    parts.push(note);
                }
                let summary = parts.join("\n\n");
                let mut res = make_task_result(
                    &input.request,
                    SubagentTaskStatus::Interrupted,
                    summary,
                    None,
                    Some(
                        "The child was interrupted before completion. These are incomplete, unverified partial findings."
                            .to_owned(),
                    ),
                );
                if !changed.is_empty() {
                    res.changed_files = Some(changed);
                }
                return Ok(res);
            }
            return Err(reason.unwrap_or_else(|| "Parent generation cancelled.".to_owned()));
        }
        RunOutcome::Finished(join_res) => {
            shutdown_write_hook(write_hook, input.on_cleanup_failure.clone()).await;
            // TS checks `modelVerificationFailure` before the watchdog failure (handled below).
            let verification_failed = response_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .model_verification_failure
                .is_some();
            let watchdog_failure = if verification_failed {
                None
            } else {
                watchdog_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).failure.clone()
            };
            if let Some(failure) = watchdog_failure {
                // `settledWatchdogFailure`: rejected with the watchdog status and its blockers,
                // keeping the partial work.
                let st = acc.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let changed = changed_files.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
                let mut res = make_task_result(
                    &input.request,
                    SubagentTaskStatus::Failed,
                    String::new(),
                    None,
                    Some(failure.reason.clone()),
                );
                let mut reports: Vec<String> = st.settled_findings.clone();
                let notes = subagent_partial_work_notes_list(&changed, 0, false);
                if !notes.is_empty() {
                    reports.push(notes.join("\n"));
                }
                if !reports.is_empty() {
                    let refs: Vec<&str> = reports.iter().map(String::as_str).collect();
                    let proj = project_subagent_completed_summary(&sanitize_partial_findings_for_parent(&refs));
                    res.summary = proj.summary;
                    res.summary_truncated = proj.summary_truncated.then_some(true);
                    res.warning = Some(format!("{} {SUBAGENT_PARTIAL_WORK_NOTE}", failure.reason).trim().to_owned());
                }
                res.acceptance_status = Some(crate::wire::SubagentAcceptanceStatus::Rejected);
                res.watchdog_status = Some(failure.status);
                if !failure.blockers.is_empty() {
                    res.acceptance_blockers = Some(failure.blockers);
                }
                if !changed.is_empty() {
                    res.changed_files = Some(changed);
                }
                return Ok(res);
            }
            // TS `stopForLimit` throws out of `prompt()`; the limit warning, not a provider
            // failure, is the result.
            let limit_stopped = limit_warning.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_some();
            match join_res {
                Ok(Err(_)) if !verification_failed && !limit_stopped => {
                    return Ok(make_task_result(
                        &input.request,
                        SubagentTaskStatus::Failed,
                        String::new(),
                        None,
                        Some("Subagent provider request failed.".to_owned()),
                    ));
                }
                Ok(Ok(outcome)) => prompt_outcome = outcome,
                Ok(Err(_)) | Err(_) => {}
            }
        }
    }

    let st = acc.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    // TS `if (verificationFailure) return withPartial(safeFailure(request, message))`: checked
    // before the watchdog failure and every limit warning.
    let verification_failure =
        response_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).model_verification_failure.clone();
    if let Some(reason) = verification_failure {
        let changed = changed_files.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let mut res = make_task_result(&input.request, SubagentTaskStatus::Failed, String::new(), None, Some(reason));
        let mut reports: Vec<String> = st.settled_findings.clone();
        let notes = subagent_partial_work_notes_list(&changed, 0, false);
        if !notes.is_empty() {
            reports.push(notes.join("\n"));
        }
        if !reports.is_empty() {
            let refs: Vec<&str> = reports.iter().map(String::as_str).collect();
            let proj = project_subagent_completed_summary(&sanitize_partial_findings_for_parent(&refs));
            res.summary = proj.summary;
            res.summary_truncated = proj.summary_truncated.then_some(true);
            res.warning =
                Some(format!("{} {SUBAGENT_PARTIAL_WORK_NOTE}", res.warning.unwrap_or_default()).trim().to_owned());
        }
        if !changed.is_empty() {
            res.changed_files = Some(changed);
        }
        return Ok(res);
    }
    if let Some(v) = st.limit_violation {
        return Ok(match v {
            LimitViolation::Output => make_task_result(
                &input.request,
                SubagentTaskStatus::Failed,
                String::new(),
                None,
                Some("Subagent exceeded its output limit.".to_owned()),
            ),
            LimitViolation::Protocol => make_task_result(
                &input.request,
                SubagentTaskStatus::Failed,
                String::new(),
                None,
                Some("Subagent exceeded its protocol limit.".to_owned()),
            ),
            LimitViolation::Event => make_task_result(
                &input.request,
                SubagentTaskStatus::Failed,
                String::new(),
                None,
                Some("Subagent exceeded its event limit.".to_owned()),
            ),
            LimitViolation::Turn => {
                let refs: Vec<&str> = st.settled_findings.iter().map(String::as_str).collect();
                let partial = subagent_partial_work_notes(&refs);
                let proj = project_subagent_completed_summary(&partial);
                make_task_result(
                    &input.request,
                    SubagentTaskStatus::Failed,
                    proj.summary,
                    if proj.summary_truncated { Some(true) } else { None },
                    Some(
                        "Subagent reached its turn limit. These are incomplete, unverified partial findings."
                            .to_owned(),
                    ),
                )
            }
        });
    }

    // `withPartial`: settled reports plus changed files, with the partial-work note.
    let changed_now = changed_files.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    let with_partial = |mut base: SubagentTaskResult| -> SubagentTaskResult {
        let mut reports: Vec<String> = st.settled_findings.clone();
        let notes = subagent_partial_work_notes_list(&changed_now, 0, false);
        if !notes.is_empty() {
            reports.push(notes.join("\n"));
        }
        if reports.is_empty() {
            return base;
        }
        let refs: Vec<&str> = reports.iter().map(String::as_str).collect();
        let proj = project_subagent_completed_summary(&sanitize_partial_findings_for_parent(&refs));
        base.summary = proj.summary;
        base.summary_truncated = proj.summary_truncated.then_some(true);
        base.warning =
            Some(format!("{} {SUBAGENT_PARTIAL_WORK_NOTE}", base.warning.unwrap_or_default()).trim().to_owned());
        base
    };
    let safe_failure = |warning: &str| {
        make_task_result(&input.request, SubagentTaskStatus::Failed, String::new(), None, Some(warning.to_owned()))
    };
    let interrupted = || {
        make_task_result(
            &input.request,
            SubagentTaskStatus::Interrupted,
            String::new(),
            None,
            Some("The child was interrupted before completion.".to_owned()),
        )
    };
    // TS `if (limitWarning) return withPartial(safeFailure(request, limitWarning))`.
    let stopped_for_limit = limit_warning.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    if let Some(warning) = stopped_for_limit {
        return Ok(with_partial(safe_failure(&warning)));
    }
    match prompt_outcome {
        SubagentChildPromptOutcome::HostFailed => {
            return Ok(with_partial(safe_failure("This helper couldn't finish.")));
        }
        SubagentChildPromptOutcome::ProviderFailed => {
            return Ok(with_partial(safe_failure("Subagent provider request failed.")));
        }
        SubagentChildPromptOutcome::AppCancelled => return Ok(with_partial(interrupted())),
        SubagentChildPromptOutcome::Completed => {}
    }

    if st.had_provider_error {
        return Ok(make_task_result(
            &input.request,
            SubagentTaskStatus::Failed,
            String::new(),
            None,
            Some("Subagent provider request failed.".to_owned()),
        ));
    }

    let observed_terminal_assistant = st.last_stop_reason.as_deref() == Some("stop");
    let reporting_warning = reporting.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    if let Some(warning) = reporting_warning {
        // TS `reportingWarning === TOKEN_REPORT_WARNING`: an interrupted run with the report.
        if warning == TOKEN_REPORT_WARNING {
            let mut base = interrupted();
            base.warning = Some(warning);
            return Ok(with_partial(base));
        }
        let has_report =
            observed_terminal_assistant && st.last_assistant_text.as_deref().is_some_and(|t| !t.trim().is_empty());
        if !has_report {
            return Ok(with_partial(safe_failure(&format!(
                "{warning} The child did not provide a final text report."
            ))));
        }
        return Ok(with_partial(safe_failure(&warning)));
    }

    if let Some(ref col) = collector {
        let c = col.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if c.status() != crate::run_store_v2::SubagentStructuredOutputStatus::Validated {
            let schema_warning = if c.status() == crate::run_store_v2::SubagentStructuredOutputStatus::Invalid {
                format!(
                    "The child did not submit a valid structured result matching outputSchema ({}).",
                    c.last_error().unwrap_or("validation failed")
                )
            } else {
                "The child finished without calling submit_result to provide a valid structured result matching outputSchema.".to_owned()
            };
            return Ok(with_partial(safe_failure(&schema_warning)));
        }
        if !observed_terminal_assistant {
            return Ok(with_partial(safe_failure("The child completed without a terminal assistant turn.")));
        }
        let text = st.last_assistant_text.as_deref().map(str::trim).unwrap_or_default();
        let proj =
            project_subagent_completed_summary(if text.is_empty() { "Submitted structured result." } else { text });
        let mut res = make_task_result(
            &input.request,
            SubagentTaskStatus::Completed,
            proj.summary,
            if proj.summary_truncated { Some(true) } else { None },
            None,
        );
        res.structured_output = c.value();
        res.structured_output_status = Some(structured_status_wire(c.status()));
        res.output_schema_digest = Some(c.schema_digest().to_owned());
        if !changed_now.is_empty() {
            res.changed_files = Some(changed_now.clone());
        }
        return Ok(res);
    }

    let terminal_ok = st.last_stop_reason.as_deref() == Some("stop")
        && st.last_assistant_text.as_deref().is_some_and(|t| !t.trim().is_empty());
    if !terminal_ok {
        return Ok(make_task_result(
            &input.request,
            SubagentTaskStatus::Failed,
            String::new(),
            None,
            Some("Child ended without a textual assistant result.".to_owned()),
        ));
    }

    let final_text = st.last_assistant_text.as_deref().unwrap_or_default();
    let proj = project_subagent_completed_summary(final_text);
    let mut res = make_task_result(
        &input.request,
        SubagentTaskStatus::Completed,
        proj.summary,
        if proj.summary_truncated { Some(true) } else { None },
        None,
    );
    let changed = changed_files.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    if !changed.is_empty() {
        res.changed_files = Some(changed);
    }
    Ok(res)
}
