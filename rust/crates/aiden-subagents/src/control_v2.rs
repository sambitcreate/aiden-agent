//! Subagent V2 live control registry and main-process document-scoped control facade
//! (1:1 port of `main/services/subagents/subagent-control-v2.ts` and
//! `main/services/subagents/subagent-control-main.ts`).

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use aiden_core::{Clock, SystemClock};
use tokio::sync::{Mutex, Notify, oneshot};

use crate::management_v2::{SubagentManagementRequestV2, parse_subagent_management_request_v2};
use crate::wire::{
    SubagentExecutionModeV2, SubagentProjectionNoticeKind, SubagentRunSnapshotV2, SubagentRunStateV2,
    SubagentWorktreeSummary,
};

#[derive(Debug, Clone, PartialEq)]
pub enum SubagentControlResultV2 {
    Status {
        snapshot: Box<SubagentRunSnapshotV2>,
    },
    Wait {
        settled: bool,
        snapshot: Box<SubagentRunSnapshotV2>,
    },
    Stop {
        changed: bool,
        snapshot: Box<SubagentRunSnapshotV2>,
    },
    Steer {
        accepted: bool,
        snapshot: Box<SubagentRunSnapshotV2>,
    },
    Retry {
        snapshot: Box<SubagentRunSnapshotV2>,
    },
    DiscardWorktree {
        snapshot: Box<SubagentRunSnapshotV2>,
        worktree_summary: SubagentWorktreeSummary,
    },
    /// TS `{ action: "detach", sourceSnapshot, snapshot }`: a live foreground run moved into the
    /// background runtime through a chat's registered detach handler.
    Detach {
        source_snapshot: Box<SubagentRunSnapshotV2>,
        snapshot: Box<SubagentRunSnapshotV2>,
    },
}

pub const MAX_SUBAGENT_CONTROL_WAITERS_PER_RUN: usize = 32;
pub const MAX_SUBAGENT_CONTROL_STEERING_PER_RUN: usize = 8;
/// The most text (in UTF-16 units, as main counts it) that may wait to steer one run.
pub const MAX_SUBAGENT_CONTROL_STEERING_CHARS_PER_RUN: usize = 32_000;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentControlDocumentScope {
    pub chat_id: String,
    pub workspace_id: String,
    pub owner_document_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentControlChatScope {
    pub chat_id: String,
    pub workspace_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedSubagentRunInfo {
    pub chat_id: String,
    pub workspace_id: String,
    pub generation_id: String,
    pub terminal: bool,
    pub execution: SubagentExecutionModeV2,
}

pub type ControlSteerHook = Arc<dyn Fn(String) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;
pub type ControlSettleHook = Arc<dyn Fn() -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

/// TS `SubagentDetachHandlerV2`: moves a live foreground run of one chat into the background
/// runtime and answers `(sourceSnapshot, snapshot)`.
pub type SubagentDetachHandlerV2 = Arc<
    dyn Fn(String) -> BoxFuture<'static, Result<(SubagentRunSnapshotV2, SubagentRunSnapshotV2), String>> + Send + Sync,
>;

/// One `registerDetachHandler(scope, detach)` registration.
struct DetachRegistration {
    id: u64,
    chat_id: String,
    workspace_id: String,
    detach: SubagentDetachHandlerV2,
}

pub type ForegroundWorktreeDiscardHandler = Arc<
    dyn Fn(String, bool) -> BoxFuture<'static, Result<(SubagentRunSnapshotV2, SubagentWorktreeSummary), String>>
        + Send
        + Sync,
>;

pub struct SubagentControlHooks {
    pub revoke_approvals: Arc<dyn Fn() + Send + Sync>,
    pub revoke_approvals_fallible: Option<Arc<dyn Fn() -> Result<(), String> + Send + Sync>>,
    pub stop: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
    pub steer: Option<ControlSteerHook>,
    pub settle: Option<ControlSettleHook>,
    pub current_snapshot: Option<Arc<dyn Fn() -> Option<SubagentRunSnapshotV2> + Send + Sync>>,
    pub on_snapshot: Option<Arc<dyn Fn(SubagentRunSnapshotV2) + Send + Sync>>,
}

impl Default for SubagentControlHooks {
    fn default() -> Self {
        Self {
            revoke_approvals: Arc::new(|| {}),
            revoke_approvals_fallible: None,
            stop: Arc::new(|| Ok(())),
            steer: None,
            settle: None,
            current_snapshot: None,
            on_snapshot: None,
        }
    }
}

impl SubagentControlHooks {
    fn invoke_revoke_approvals(&self) -> Result<(), String> {
        if let Some(ref f) = self.revoke_approvals_fallible {
            f()?;
        }
        (self.revoke_approvals)();
        Ok(())
    }
}

pub struct SubagentControlRegistration {
    pub snapshot: SubagentRunSnapshotV2,
    pub owner_document_id: String,
    pub hooks: SubagentControlHooks,
}

fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

struct PendingSteerItem {
    instruction: String,
    done: oneshot::Sender<Result<SubagentRunSnapshotV2, String>>,
}

struct Entry {
    snapshot: SubagentRunSnapshotV2,
    owner_document_id: String,
    hooks: SubagentControlHooks,
    stopped_fenced: bool,
    active_waiters: usize,
    steering_queue: VecDeque<PendingSteerItem>,
    steering_busy: bool,
    /// Length of the instruction being delivered, which left the queue but still counts.
    steering_active_chars: usize,
    terminal_notify: Arc<Notify>,
    stop_notify: Arc<Notify>,
}

/// `SubagentControlRegistryV2`: enforces exact `(chatId, workspaceId, ownerDocumentId,
/// authorityRevision)` proof, one-shot approval-fencing `stop` immune to late terminal
/// overwrite, bounded `wait`, and serial abort-aware `steer`.
pub struct SubagentControlRegistryV2 {
    clock: Arc<dyn Clock>,
    max_records: Option<usize>,
    entries: Arc<Mutex<HashMap<String, Entry>>>,
}

impl SubagentControlRegistryV2 {
    pub fn new(clock: Option<Arc<dyn Clock>>) -> Self {
        Self::with_max_records(clock, None)
    }

    pub fn with_max_records(clock: Option<Arc<dyn Clock>>, max_records: Option<usize>) -> Self {
        Self {
            clock: clock.unwrap_or_else(|| Arc::new(SystemClock::new())),
            max_records,
            entries: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub async fn register(&self, reg: SubagentControlRegistration) -> Result<(), String> {
        let mut guard = self.entries.lock().await;
        if guard.contains_key(&reg.snapshot.run_id) {
            return Err(format!("Subagent run '{}' is already registered.", reg.snapshot.run_id));
        }
        // Validate terminal approval revocation BEFORE evicting any accepted record at capacity.
        if reg.snapshot.state.is_terminal() {
            reg.hooks.invoke_revoke_approvals()?;
        }
        if let Some(cap) = self.max_records
            && guard.len() >= cap
        {
            let oldest_terminal = guard
                .iter()
                .filter(|(_, e)| e.snapshot.state.is_terminal())
                .min_by_key(|(_, e)| (e.snapshot.updated_at, e.snapshot.finished_at.unwrap_or(0)))
                .map(|(k, _)| k.clone());
            if let Some(evict_id) = oldest_terminal {
                guard.remove(&evict_id);
            } else {
                return Err("Subagent control registry capacity reached with active runs.".to_owned());
            }
        }
        let stopped_fenced = reg.snapshot.state == SubagentRunStateV2::Stopped;
        guard.insert(
            reg.snapshot.run_id.clone(),
            Entry {
                snapshot: reg.snapshot,
                owner_document_id: reg.owner_document_id,
                hooks: reg.hooks,
                stopped_fenced,
                active_waiters: 0,
                steering_queue: VecDeque::new(),
                steering_busy: false,
                steering_active_chars: 0,
                terminal_notify: Arc::new(Notify::new()),
                stop_notify: Arc::new(Notify::new()),
            },
        );
        Ok(())
    }

    pub async fn update(&self, run_id: &str, next: SubagentRunSnapshotV2) -> Result<SubagentRunSnapshotV2, String> {
        let mut guard = self.entries.lock().await;
        let entry = guard.get_mut(run_id).ok_or_else(|| "Subagent control registration is unavailable.".to_owned())?;
        // Direct stopped transitions must go through stop(); terminal runs cannot advance or move backward.
        if entry.stopped_fenced || entry.snapshot.state.is_terminal() || next.state == SubagentRunStateV2::Stopped {
            return Err("Subagent lifecycle cannot move backward.".to_owned());
        }
        if next.revision <= entry.snapshot.revision {
            return Err("Subagent lifecycle cannot move backward.".to_owned());
        }
        // Preserve task_truncated provenance; report facts (report_truncated / display_filtered) only at terminal.
        let prev_had_task_trunc = entry
            .snapshot
            .projection_notices
            .as_ref()
            .is_some_and(|n| n.contains(&SubagentProjectionNoticeKind::TaskTruncated));
        if prev_had_task_trunc
            && !next
                .projection_notices
                .as_ref()
                .is_some_and(|n| n.contains(&SubagentProjectionNoticeKind::TaskTruncated))
        {
            return Err("Subagent lifecycle cannot move backward.".to_owned());
        }
        if !next.state.is_terminal()
            && next.projection_notices.as_ref().is_some_and(|n| {
                n.contains(&SubagentProjectionNoticeKind::DisplayFiltered)
                    || n.contains(&SubagentProjectionNoticeKind::ReportTruncated)
            })
        {
            return Err("Subagent lifecycle cannot move backward.".to_owned());
        }
        if next.state.is_terminal() {
            entry.hooks.invoke_revoke_approvals()?;
            for item in entry.steering_queue.drain(..) {
                drop(item.done.send(Err("Subagent run ended before steering could be delivered.".to_owned())));
            }
            entry.steering_busy = false;
            entry.steering_active_chars = 0;
            entry.stop_notify.notify_waiters();
            entry.terminal_notify.notify_waiters();
        }
        entry.snapshot = next;
        Ok(entry.snapshot.clone())
    }

    pub async fn sync_terminal_worktree_summary(
        &self,
        run_id: &str,
        next: SubagentRunSnapshotV2,
    ) -> Result<SubagentRunSnapshotV2, String> {
        let mut guard = self.entries.lock().await;
        let entry = guard.get_mut(run_id).ok_or_else(|| "Subagent control registration is unavailable.".to_owned())?;
        if next.revision <= entry.snapshot.revision {
            return Err("Subagent lifecycle cannot move backward.".to_owned());
        }
        entry.snapshot = next;
        Ok(entry.snapshot.clone())
    }

    pub async fn try_unregister_prepared(&self, run_id: &str, owner_document_id: &str) -> Result<bool, String> {
        let mut guard = self.entries.lock().await;
        let Some(entry) = guard.get(run_id) else {
            return Ok(false);
        };
        if entry.owner_document_id != owner_document_id {
            return Ok(false);
        }
        if entry.snapshot.state != SubagentRunStateV2::Queued || entry.snapshot.revision != 1 {
            return Err("Only an unlaunched queued preparation can be unregistered.".to_owned());
        }
        entry.hooks.invoke_revoke_approvals()?;
        guard.remove(run_id);
        Ok(true)
    }

    pub async fn unregister_prepared(&self, run_id: &str, owner_document_id: &str) -> bool {
        self.try_unregister_prepared(run_id, owner_document_id).await.unwrap_or(false)
    }

    pub async fn state_for_run(&self, run_id: &str, owner_document_id: &str) -> Option<SubagentRunStateV2> {
        let guard = self.entries.lock().await;
        guard.get(run_id).filter(|e| e.owner_document_id == owner_document_id).map(|e| e.snapshot.state)
    }

    pub async fn tracked_run(&self, run_id: &str) -> Option<TrackedSubagentRunInfo> {
        let guard = self.entries.lock().await;
        guard.get(run_id).map(|e| TrackedSubagentRunInfo {
            chat_id: e.snapshot.chat_id.clone(),
            workspace_id: e.snapshot.workspace_id.clone(),
            generation_id: e.snapshot.generation_id.clone(),
            terminal: e.snapshot.state.is_terminal(),
            execution: e.snapshot.execution,
        })
    }

    pub async fn len(&self) -> usize {
        self.entries.lock().await.len()
    }

    pub async fn is_empty(&self) -> bool {
        self.entries.lock().await.is_empty()
    }

    pub async fn authority_revision_for_document(
        &self,
        scope: &SubagentControlDocumentScope,
        run_id: &str,
    ) -> Result<u32, String> {
        let guard = self.entries.lock().await;
        let entry = guard
            .get(run_id)
            .ok_or_else(|| "Subagent run authority does not match the requesting scope.".to_owned())?;
        if entry.snapshot.chat_id != scope.chat_id
            || entry.snapshot.workspace_id != scope.workspace_id
            || entry.owner_document_id != scope.owner_document_id
        {
            return Err("Subagent run authority does not match the requesting scope.".to_owned());
        }
        Ok(entry.snapshot.authority_revision)
    }

    fn request_run_id(request: &SubagentManagementRequestV2) -> &str {
        match request {
            SubagentManagementRequestV2::Status { run_id, .. }
            | SubagentManagementRequestV2::Stop { run_id, .. }
            | SubagentManagementRequestV2::Wait { run_id, .. }
            | SubagentManagementRequestV2::Steer { run_id, .. }
            | SubagentManagementRequestV2::Retry { run_id, .. }
            | SubagentManagementRequestV2::Detach { run_id, .. }
            | SubagentManagementRequestV2::Resume { run_id, .. }
            | SubagentManagementRequestV2::DiscardWorktree { run_id, .. } => run_id,
            SubagentManagementRequestV2::ResumeWorkflow { workflow_id, .. } => workflow_id,
        }
    }

    pub async fn execute(
        &self,
        request: &SubagentManagementRequestV2,
        owner_document_id: &str,
        chat_id: &str,
        workspace_id: &str,
        authority_revision: u32,
    ) -> Result<SubagentControlResultV2, String> {
        match request {
            SubagentManagementRequestV2::Status { run_id, .. } => {
                let settle = {
                    let guard = self.entries.lock().await;
                    let entry = Self::verify_owner(
                        &guard,
                        run_id,
                        owner_document_id,
                        chat_id,
                        workspace_id,
                        authority_revision,
                    )?;
                    entry.hooks.settle.clone()
                };
                if let Some(f) = settle {
                    f().await?;
                }
                let guard = self.entries.lock().await;
                let entry =
                    Self::verify_owner(&guard, run_id, owner_document_id, chat_id, workspace_id, authority_revision)?;
                Ok(SubagentControlResultV2::Status { snapshot: Box::new(entry.snapshot.clone()) })
            }
            SubagentManagementRequestV2::Stop { run_id, .. } => {
                self.stop_verified(run_id, Some((owner_document_id, authority_revision)), chat_id, workspace_id).await
            }
            SubagentManagementRequestV2::Wait { run_id, timeout_ms, .. } => {
                let notify = {
                    let mut guard = self.entries.lock().await;
                    let entry = Self::verify_owner_mut(
                        &mut guard,
                        run_id,
                        owner_document_id,
                        chat_id,
                        workspace_id,
                        authority_revision,
                    )?;
                    if entry.snapshot.state.is_terminal() {
                        return Ok(SubagentControlResultV2::Wait {
                            settled: true,
                            snapshot: Box::new(entry.snapshot.clone()),
                        });
                    }
                    if entry.active_waiters >= MAX_SUBAGENT_CONTROL_WAITERS_PER_RUN {
                        return Err("Too many waits are already active for this subagent run.".to_owned());
                    }
                    entry.active_waiters += 1;
                    entry.terminal_notify.clone()
                };

                let notified = if *timeout_ms == 0 {
                    false
                } else {
                    tokio::time::timeout(std::time::Duration::from_millis(*timeout_ms), notify.notified()).await.is_ok()
                };

                let mut guard = self.entries.lock().await;
                if let Some(entry) = guard.get_mut(run_id) {
                    entry.active_waiters = entry.active_waiters.saturating_sub(1);
                    let settled = entry.snapshot.state.is_terminal();
                    Ok(SubagentControlResultV2::Wait {
                        settled: settled || notified,
                        snapshot: Box::new(entry.snapshot.clone()),
                    })
                } else {
                    Err("Subagent control registration is unavailable.".to_owned())
                }
            }
            SubagentManagementRequestV2::Steer { run_id, instruction, .. } => {
                let (rx, should_spawn_pump, steer_fn, stop_notify) = {
                    let mut guard = self.entries.lock().await;
                    let entry = Self::verify_owner_mut(
                        &mut guard,
                        run_id,
                        owner_document_id,
                        chat_id,
                        workspace_id,
                        authority_revision,
                    )?;
                    if entry.snapshot.state.is_terminal() {
                        return Err("Cannot steer a terminal subagent run.".to_owned());
                    }
                    let in_flight = usize::from(entry.steering_busy) + entry.steering_queue.len();
                    let waiting_chars = entry.steering_active_chars
                        + entry.steering_queue.iter().map(|item| utf16_len(&item.instruction)).sum::<usize>();
                    if in_flight >= MAX_SUBAGENT_CONTROL_STEERING_PER_RUN
                        || waiting_chars + utf16_len(instruction) > MAX_SUBAGENT_CONTROL_STEERING_CHARS_PER_RUN
                    {
                        return Err("Subagent steering queue is full.".to_owned());
                    }
                    let Some(steer_fn) = entry.hooks.steer.clone() else {
                        return Err("Subagent steering is unavailable for this run.".to_owned());
                    };
                    let (tx, rx) = oneshot::channel();
                    entry.steering_queue.push_back(PendingSteerItem { instruction: instruction.clone(), done: tx });
                    let spawn = if !entry.steering_busy {
                        entry.steering_busy = true;
                        true
                    } else {
                        false
                    };
                    (rx, spawn, steer_fn, entry.stop_notify.clone())
                };

                if should_spawn_pump {
                    let entries = Arc::clone(&self.entries);
                    let rid = run_id.clone();
                    tokio::spawn(async move {
                        loop {
                            let next_item = {
                                let mut guard = entries.lock().await;
                                let Some(entry) = guard.get_mut(&rid) else {
                                    break;
                                };
                                if entry.snapshot.state.is_terminal() {
                                    for item in entry.steering_queue.drain(..) {
                                        drop(item.done.send(Err(
                                            "Subagent run ended before steering could be delivered.".to_owned(),
                                        )));
                                    }
                                    entry.steering_busy = false;
                                    entry.steering_active_chars = 0;
                                    break;
                                }
                                match entry.steering_queue.pop_front() {
                                    Some(item) => {
                                        entry.steering_active_chars = utf16_len(&item.instruction);
                                        item
                                    }
                                    None => {
                                        entry.steering_busy = false;
                                        entry.steering_active_chars = 0;
                                        break;
                                    }
                                }
                            };

                            let fut = steer_fn(next_item.instruction);
                            let outcome = tokio::select! {
                                res = fut => res,
                                _ = stop_notify.notified() => Err("Subagent run was stopped by its owner.".to_owned()),
                            };

                            let snap_or_err = {
                                let mut guard = entries.lock().await;
                                match outcome {
                                    Ok(()) => {
                                        if let Some(entry) = guard.get(&rid) {
                                            if entry.snapshot.state.is_terminal() {
                                                Err("Subagent run ended before steering could be delivered.".to_owned())
                                            } else {
                                                Ok(entry.snapshot.clone())
                                            }
                                        } else {
                                            Err("Subagent control registration is unavailable.".to_owned())
                                        }
                                    }
                                    Err(err) => {
                                        if let Some(entry) = guard.get_mut(&rid) {
                                            for rem in entry.steering_queue.drain(..) {
                                                drop(rem.done.send(Err(err.clone())));
                                            }
                                            entry.steering_busy = false;
                                            entry.steering_active_chars = 0;
                                        }
                                        drop(next_item.done.send(Err(err)));
                                        break;
                                    }
                                }
                            };
                            drop(next_item.done.send(snap_or_err));
                        }
                    });
                }

                let snap =
                    rx.await.map_err(|_| "Subagent run ended before steering could be delivered.".to_owned())??;
                Ok(SubagentControlResultV2::Steer { accepted: true, snapshot: Box::new(snap) })
            }
            SubagentManagementRequestV2::Retry { .. }
            | SubagentManagementRequestV2::Detach { .. }
            | SubagentManagementRequestV2::Resume { .. }
            | SubagentManagementRequestV2::DiscardWorktree { .. }
            | SubagentManagementRequestV2::ResumeWorkflow { .. } => {
                Err("This management action must be executed through SubagentControlMainV2.".to_owned())
            }
        }
    }

    pub async fn stop_for_chat(
        &self,
        scope: &SubagentControlChatScope,
        run_id: &str,
    ) -> Result<Option<(bool, SubagentRunSnapshotV2)>, String> {
        let exists = {
            let guard = self.entries.lock().await;
            guard
                .get(run_id)
                .is_some_and(|e| e.snapshot.chat_id == scope.chat_id && e.snapshot.workspace_id == scope.workspace_id)
        };
        if !exists {
            return Ok(None);
        }
        match self.stop_verified(run_id, None, &scope.chat_id, &scope.workspace_id).await? {
            SubagentControlResultV2::Stop { changed, snapshot } => Ok(Some((changed, *snapshot))),
            _ => Ok(None),
        }
    }

    pub async fn stop_all(&self) -> usize {
        let run_ids: Vec<(String, String, String)> = {
            let guard = self.entries.lock().await;
            guard
                .values()
                .filter(|e| !e.snapshot.state.is_terminal())
                .map(|e| (e.snapshot.run_id.clone(), e.snapshot.chat_id.clone(), e.snapshot.workspace_id.clone()))
                .collect()
        };
        let mut stopped = 0;
        for (run_id, chat_id, workspace_id) in run_ids {
            if let Ok(SubagentControlResultV2::Stop { changed: true, .. }) =
                self.stop_verified(&run_id, None, &chat_id, &workspace_id).await
            {
                stopped += 1;
            }
        }
        stopped
    }

    async fn stop_verified(
        &self,
        run_id: &str,
        doc_check: Option<(&str, u32)>,
        chat_id: &str,
        workspace_id: &str,
    ) -> Result<SubagentControlResultV2, String> {
        // 1. Drain pending projector persistence BEFORE deriving the stop revision.
        let (settle, revoke, revoke_fallible, stop_hook, current_fn, on_snapshot, already_terminal) = {
            let guard = self.entries.lock().await;
            let entry = guard
                .get(run_id)
                .ok_or_else(|| "Subagent run authority does not match the requesting scope.".to_owned())?;
            if entry.snapshot.chat_id != chat_id || entry.snapshot.workspace_id != workspace_id {
                return Err("Subagent run authority does not match the requesting scope.".to_owned());
            }
            if let Some((doc_id, auth_rev)) = doc_check
                && (entry.owner_document_id != doc_id || entry.snapshot.authority_revision != auth_rev)
            {
                return Err("Subagent run authority does not match the requesting scope.".to_owned());
            }
            (
                entry.hooks.settle.clone(),
                entry.hooks.revoke_approvals.clone(),
                entry.hooks.revoke_approvals_fallible.clone(),
                entry.hooks.stop.clone(),
                entry.hooks.current_snapshot.clone(),
                entry.hooks.on_snapshot.clone(),
                entry.snapshot.state.is_terminal(),
            )
        };

        if already_terminal {
            let guard = self.entries.lock().await;
            let entry = guard.get(run_id).ok_or_else(|| "Subagent control registration is unavailable.".to_owned())?;
            return Ok(SubagentControlResultV2::Stop { changed: false, snapshot: Box::new(entry.snapshot.clone()) });
        }

        if let Some(f) = settle.as_ref() {
            f().await?;
        }

        // 2. Revoke approvals and invoke stop hook (mandatory; rollback if hook fails).
        if let Some(ref f) = revoke_fallible {
            f()?;
        }
        revoke();
        stop_hook()?;

        let now = self.clock.now_ms();
        let next_snapshot = {
            let mut guard = self.entries.lock().await;
            let entry =
                guard.get_mut(run_id).ok_or_else(|| "Subagent control registration is unavailable.".to_owned())?;
            if entry.snapshot.state.is_terminal() {
                return Ok(SubagentControlResultV2::Stop {
                    changed: false,
                    snapshot: Box::new(entry.snapshot.clone()),
                });
            }
            // Rebase over non-durable live telemetry before deriving stop revision.
            let base = current_fn
                .as_ref()
                .and_then(|f| f())
                .filter(|live| live.revision >= entry.snapshot.revision)
                .unwrap_or_else(|| entry.snapshot.clone());
            let mut stopped = base;
            stopped.revision += 1;
            stopped.state = SubagentRunStateV2::Stopped;
            stopped.activity = None;
            stopped.updated_at = now.max(stopped.updated_at);
            stopped.finished_at = Some(stopped.updated_at);
            entry.snapshot = stopped.clone();
            entry.stopped_fenced = true;
            for item in entry.steering_queue.drain(..) {
                drop(item.done.send(Err("Subagent run was stopped by its owner.".to_owned())));
            }
            entry.steering_busy = false;
            entry.steering_active_chars = 0;
            entry.stop_notify.notify_waiters();
            entry.terminal_notify.notify_waiters();
            stopped
        };

        if let Some(cb) = on_snapshot {
            cb(next_snapshot.clone());
        }
        if let Some(f) = settle {
            f().await?;
        }

        Ok(SubagentControlResultV2::Stop { changed: true, snapshot: Box::new(next_snapshot) })
    }

    pub async fn retry_with_handler(
        &self,
        scope: &SubagentControlDocumentScope,
        authority_revision: u32,
        source_run_id: &str,
        id_fn: &(dyn Fn() -> String + Send + Sync),
        handler: &RetryPreparationHandler,
    ) -> Result<(SubagentRunSnapshotV2, SubagentRunSnapshotV2), String> {
        let source_snap = {
            let guard = self.entries.lock().await;
            let entry = Self::verify_owner(
                &guard,
                source_run_id,
                &scope.owner_document_id,
                &scope.chat_id,
                &scope.workspace_id,
                authority_revision,
            )?;
            if !entry.snapshot.state.is_terminal() {
                return Err("Only a terminal subagent run can be retried.".to_owned());
            }
            entry.hooks.invoke_revoke_approvals()?;
            entry.snapshot.clone()
        };
        // `allocateRetryIdentities`.
        let identities = || {
            let id = id_fn();
            [format!("run-{id}"), format!("child-{id}"), format!("group-{id}")]
        };
        let [new_run_id, new_child_id, new_group_id] = (0..128)
            .map(|_| identities())
            .find(|ids| ids.iter().all(|id| crate::safe_text::is_safe_subagent_identifier(id)))
            .ok_or("Could not allocate a safe subagent retry identity.")?;
        let prepared = handler(RetryPreparationRequest {
            run_id: new_run_id.clone(),
            child_id: new_child_id.clone(),
            group_id: new_group_id.clone(),
            retry_of_run_id: source_run_id.to_owned(),
            scope: scope.clone(),
        })
        .await?;
        let snap = &prepared.registration.snapshot;
        if snap.run_id != new_run_id
            || snap.child_id != new_child_id
            || snap.retry_of_run_id.as_deref() != Some(source_run_id)
            || snap.state != SubagentRunStateV2::Queued
            || snap.revision != 1
            || snap.turns != 0
            || snap.tools != 0
            || snap.tokens != 0
            || snap.finished_at.is_some()
        {
            return Err("Retry preparation must carry bound lineage and clean runtime state.".to_owned());
        }
        let snapshot = prepared.registration.snapshot.clone();
        self.register(prepared.registration).await?;
        (prepared.start)();
        Ok((source_snap, snapshot))
    }

    fn verify_owner<'a>(
        guard: &'a HashMap<String, Entry>,
        run_id: &str,
        owner_document_id: &str,
        chat_id: &str,
        workspace_id: &str,
        authority_revision: u32,
    ) -> Result<&'a Entry, String> {
        let entry = guard
            .get(run_id)
            .ok_or_else(|| "Subagent run authority does not match the requesting scope.".to_owned())?;
        if entry.owner_document_id != owner_document_id
            || entry.snapshot.chat_id != chat_id
            || entry.snapshot.workspace_id != workspace_id
            || entry.snapshot.authority_revision != authority_revision
        {
            return Err("Subagent run authority does not match the requesting scope.".to_owned());
        }
        Ok(entry)
    }

    fn verify_owner_mut<'a>(
        guard: &'a mut HashMap<String, Entry>,
        run_id: &str,
        owner_document_id: &str,
        chat_id: &str,
        workspace_id: &str,
        authority_revision: u32,
    ) -> Result<&'a mut Entry, String> {
        let entry = guard
            .get_mut(run_id)
            .ok_or_else(|| "Subagent run authority does not match the requesting scope.".to_owned())?;
        if entry.owner_document_id != owner_document_id
            || entry.snapshot.chat_id != chat_id
            || entry.snapshot.workspace_id != workspace_id
            || entry.snapshot.authority_revision != authority_revision
        {
            return Err("Subagent run authority does not match the requesting scope.".to_owned());
        }
        Ok(entry)
    }
}

#[derive(Debug, Clone)]
pub struct RetryPreparationRequest {
    pub run_id: String,
    pub child_id: String,
    pub group_id: String,
    pub retry_of_run_id: String,
    pub scope: SubagentControlDocumentScope,
}

pub struct PreparedRetryRun {
    pub registration: SubagentControlRegistration,
    pub start: Box<dyn FnOnce() + Send>,
}

pub type RetryPreparationHandler =
    Arc<dyn Fn(RetryPreparationRequest) -> BoxFuture<'static, Result<PreparedRetryRun, String>> + Send + Sync>;

pub trait BackgroundControlBridge: Send + Sync {
    fn has_run<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, bool>;
    fn tracked_run<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Option<TrackedSubagentRunInfo>>;
    fn execute_for_chat<'a>(
        &'a self,
        scope: &'a SubagentControlChatScope,
        request: &'a SubagentManagementRequestV2,
    ) -> BoxFuture<'a, Result<SubagentControlResultV2, String>>;
    fn stop_for_chat<'a>(
        &'a self,
        scope: &'a SubagentControlChatScope,
        run_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<(bool, SubagentRunSnapshotV2)>, String>>;
}

/// `SubagentControlMainV2`: document-scoped main-process control coordinator wrapping
/// `SubagentControlRegistryV2`, optional one-time retry preparation, and background delegation.
pub struct SubagentControlMainV2 {
    registry: SubagentControlRegistryV2,
    retry_handler: Mutex<Option<RetryPreparationHandler>>,
    background: Mutex<Option<Arc<dyn BackgroundControlBridge>>>,
    fg_worktree_discard: Mutex<Option<ForegroundWorktreeDiscardHandler>>,
    id_fn: Arc<dyn Fn() -> String + Send + Sync>,
    detach_handlers: std::sync::Mutex<Vec<DetachRegistration>>,
    next_detach_id: std::sync::atomic::AtomicU64,
}

impl SubagentControlMainV2 {
    pub fn new(clock: Option<Arc<dyn Clock>>, id_fn: Option<Arc<dyn Fn() -> String + Send + Sync>>) -> Self {
        Self {
            registry: SubagentControlRegistryV2::new(clock),
            retry_handler: Mutex::new(None),
            background: Mutex::new(None),
            fg_worktree_discard: Mutex::new(None),
            id_fn: id_fn.unwrap_or_else(|| Arc::new(|| uuid::Uuid::new_v4().to_string())),
            detach_handlers: std::sync::Mutex::new(Vec::new()),
            next_detach_id: std::sync::atomic::AtomicU64::new(1),
        }
    }

    /// TS `registerDetachHandler(scope, detach)`: returns the id `unregister_detach_handler` takes.
    pub fn register_detach_handler(&self, chat_id: &str, workspace_id: &str, detach: SubagentDetachHandlerV2) -> u64 {
        let id = self.next_detach_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.detach_handlers.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(DetachRegistration {
            id,
            chat_id: chat_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            detach,
        });
        id
    }

    /// The disposer `registerDetachHandler` returns.
    pub fn unregister_detach_handler(&self, id: u64) {
        self.detach_handlers.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|entry| entry.id != id);
    }

    /// Whether a run has a live (foreground) control binding: TS `bindings.has(runId)`.
    pub async fn has_binding(&self, run_id: &str) -> bool {
        self.registry.tracked_run(run_id).await.is_some()
    }

    pub async fn register(&self, reg: SubagentControlRegistration) -> Result<(), String> {
        self.registry.register(reg).await
    }

    pub async fn update(&self, run_id: &str, snapshot: SubagentRunSnapshotV2) -> Result<SubagentRunSnapshotV2, String> {
        self.registry.update(run_id, snapshot).await
    }

    pub async fn unregister_prepared(&self, run_id: &str, owner_document_id: &str) -> bool {
        self.registry.unregister_prepared(run_id, owner_document_id).await
    }

    pub async fn state_for_run(&self, run_id: &str, owner_document_id: &str) -> Option<SubagentRunStateV2> {
        self.registry.state_for_run(run_id, owner_document_id).await
    }

    pub async fn len(&self) -> usize {
        self.registry.len().await
    }

    pub async fn is_empty(&self) -> bool {
        self.registry.is_empty().await
    }

    pub async fn install_retry_preparation(&self, handler: RetryPreparationHandler) -> Result<(), String> {
        let mut guard = self.retry_handler.lock().await;
        if guard.is_some() {
            return Err("Subagent retry preparation is already installed.".to_owned());
        }
        *guard = Some(handler);
        Ok(())
    }

    pub async fn remove_retry_preparation(&self) {
        *self.retry_handler.lock().await = None;
    }

    pub async fn install_background_control(&self, bridge: Arc<dyn BackgroundControlBridge>) {
        *self.background.lock().await = Some(bridge);
    }

    /// Lets go of every installed handler and bridge. They hold the host that holds this plane, so
    /// a closing host calls it once its runs have ended.
    pub fn detach_host(&self) {
        fn take<T>(slot: &Mutex<Option<T>>) -> Option<T> {
            slot.try_lock().ok().and_then(|mut slot| slot.take())
        }
        drop((take(&self.retry_handler), take(&self.background), take(&self.fg_worktree_discard)));
        let detach =
            std::mem::take(&mut *self.detach_handlers.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        drop(detach);
        let entries = self.registry.entries.try_lock().map(|mut entries| std::mem::take(&mut *entries)).ok();
        drop(entries);
    }

    pub async fn install_foreground_worktree_discard(&self, handler: ForegroundWorktreeDiscardHandler) {
        *self.fg_worktree_discard.lock().await = Some(handler);
    }

    pub async fn tracked_run(&self, run_id: &str) -> Option<TrackedSubagentRunInfo> {
        if let Some(info) = self.registry.tracked_run(run_id).await {
            return Some(info);
        }
        let bg = self.background.lock().await.clone();
        if let Some(b) = bg {
            return b.tracked_run(run_id).await;
        }
        None
    }

    pub async fn stop_for_chat(
        &self,
        scope: &SubagentControlChatScope,
        run_id: &str,
    ) -> Result<Option<(bool, SubagentRunSnapshotV2)>, String> {
        if let Some(res) = self.registry.stop_for_chat(scope, run_id).await? {
            return Ok(Some(res));
        }
        let bg = self.background.lock().await.clone();
        if let Some(b) = bg {
            return b.stop_for_chat(scope, run_id).await;
        }
        Ok(None)
    }

    pub async fn stop_all(&self) -> usize {
        self.registry.stop_all().await
    }

    pub async fn execute_for_document(
        &self,
        scope: &SubagentControlDocumentScope,
        raw_request: &serde_json::Value,
    ) -> Result<SubagentControlResultV2, String> {
        let request = parse_subagent_management_request_v2(raw_request)?;
        self.execute_parsed_for_document(scope, &request).await
    }

    pub async fn execute_parsed_for_document(
        &self,
        scope: &SubagentControlDocumentScope,
        request: &SubagentManagementRequestV2,
    ) -> Result<SubagentControlResultV2, String> {
        let run_id = SubagentControlRegistryV2::request_run_id(request);
        // Check background delegation first if run is owned by background runtime (reload-resilient).
        if self.registry.tracked_run(run_id).await.is_none() {
            let bg = self.background.lock().await.clone();
            if let Some(b) = bg
                && b.has_run(run_id).await
            {
                let chat_scope = SubagentControlChatScope {
                    chat_id: scope.chat_id.clone(),
                    workspace_id: scope.workspace_id.clone(),
                };
                return b.execute_for_chat(&chat_scope, request).await;
            }
        }

        let auth_rev = self.registry.authority_revision_for_document(scope, run_id).await?;

        // TS `executeForDocument` detach: only an active bound foreground run, through the chat's
        // registered detach handlers (the last error wins when every handler refuses).
        if let SubagentManagementRequestV2::Detach { run_id, .. } = request {
            if self.registry.tracked_run(run_id).await.is_some_and(|tracked| tracked.terminal) {
                return Err("Only an active foreground subagent can be detached.".to_owned());
            }
            let handlers: Vec<SubagentDetachHandlerV2> = self
                .detach_handlers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .filter(|entry| entry.chat_id == scope.chat_id && entry.workspace_id == scope.workspace_id)
                .map(|entry| Arc::clone(&entry.detach))
                .collect();
            if handlers.is_empty() {
                return Err("No active foreground detach bridge is available for this chat.".to_owned());
            }
            let mut last_error = "Could not detach this foreground subagent.".to_owned();
            for handler in handlers {
                match handler(run_id.clone()).await {
                    Ok((source, snapshot)) => {
                        return Ok(SubagentControlResultV2::Detach {
                            source_snapshot: Box::new(source),
                            snapshot: Box::new(snapshot),
                        });
                    }
                    Err(error) => last_error = error,
                }
            }
            return Err(last_error);
        }

        if let SubagentManagementRequestV2::Retry { run_id, .. } = request {
            let handler = self
                .retry_handler
                .lock()
                .await
                .clone()
                .ok_or_else(|| "Subagent retry preparation is unavailable.".to_owned())?;
            let (_, snapshot) =
                self.registry.retry_with_handler(scope, auth_rev, run_id, self.id_fn.as_ref(), &handler).await?;
            return Ok(SubagentControlResultV2::Retry { snapshot: Box::new(snapshot) });
        }

        if let SubagentManagementRequestV2::DiscardWorktree { run_id, confirmed, .. } = request {
            let handler = self
                .fg_worktree_discard
                .lock()
                .await
                .clone()
                .ok_or_else(|| "Foreground worktree discard is unavailable.".to_owned())?;
            let (updated_snapshot, worktree_summary) = handler(run_id.clone(), *confirmed).await?;
            let synced = self.registry.sync_terminal_worktree_summary(run_id, updated_snapshot).await?;
            return Ok(SubagentControlResultV2::DiscardWorktree { snapshot: Box::new(synced), worktree_summary });
        }

        self.registry.execute(request, &scope.owner_document_id, &scope.chat_id, &scope.workspace_id, auth_rev).await
    }
}
