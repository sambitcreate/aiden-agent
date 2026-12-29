//! What still keeps a started chat busy after its turn ended, and how all of it stops
//! (`main/services/chat-orchestration/child-chat-work-ledger.ts`).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;

use super::links::ChatLinkRunEnd;
use crate::host_runs::{HostRunState, HostRunSummary};

pub type WorkTask = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Something in a chat changed that may start, keep or end its background work.
#[derive(Debug, Clone, PartialEq)]
pub enum ChildChatWorkChange {
    /// A run of the chat began, changed state or ended.
    Run(HostRunSummary),
    /// A job, a helper or a notice of the chat changed.
    Work { chat_id: String },
}

impl ChildChatWorkChange {
    pub fn chat_id(&self) -> &str {
        match self {
            Self::Run(run) => &run.chat_id,
            Self::Work { chat_id } => chat_id,
        }
    }
}

/// A background helper of the chat, as the ledger needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildChatHelper {
    pub run_id: String,
    pub workspace_id: String,
    /// It has not ended.
    pub active: bool,
    /// The chat already has the news of its end.
    pub told: bool,
}

/// Where the ledger looks and what it stops (`ChildChatWorkLedgerDeps`).
///
/// Work is handed on in one direction: a job or helper ends, its notice is on its way, the notice
/// starts a turn. Whoever hands on must show the next step before it hides its own, and report a
/// change after that.
#[async_trait]
pub trait ChildChatWorkPorts: Send + Sync {
    /// A running job that is not marked to stop once the chat settles, or one whose end still has
    /// to be told.
    fn has_blocking_job(&self, chat_id: &str) -> bool;
    fn has_running_job(&self, chat_id: &str) -> bool;
    async fn helpers(&self, chat_id: &str) -> Vec<ChildChatHelper>;
    /// A helper's end waits to be told, or is being told.
    fn has_pending_helper_notice(&self, chat_id: &str) -> bool;
    fn has_pending_notice(&self, chat_id: &str) -> bool;
    /// The chat's newest run.
    fn current_run(&self, chat_id: &str) -> Option<HostRunSummary>;
    fn run_summary(&self, run_id: &str) -> Option<HostRunSummary>;

    /// Calls `listener` after every change, for as long as the ports exist.
    fn subscribe(&self, listener: Arc<dyn Fn(ChildChatWorkChange) + Send + Sync>);
    /// Runs `task` off the caller's thread.
    fn spawn(&self, task: WorkTask);

    /// Whether the run was still active and was asked to stop.
    async fn cancel_run(&self, chat_id: &str, run_id: &str) -> bool;
    /// The chat won't be told that this helper ended.
    async fn mark_helper_stopped_by_caller(&self, chat_id: &str, helper: &ChildChatHelper);
    /// Whether the helper was still active and was stopped.
    async fn stop_helper(&self, chat_id: &str, helper: &ChildChatHelper) -> bool;
    /// Aborts whatever helper session of the chat is still live.
    fn abort_helpers(&self, chat_id: &str);
    /// Stops every job of the chat, also those that would keep running.
    async fn stop_jobs(&self, chat_id: &str);
}

/// How a run that ended reads to the lead; `None` while it is active.
pub fn host_run_end(state: HostRunState) -> Option<ChatLinkRunEnd> {
    match state {
        HostRunState::Done => Some(ChatLinkRunEnd::Done),
        HostRunState::Cancelled => Some(ChatLinkRunEnd::Stopped),
        HostRunState::Failed => Some(ChatLinkRunEnd::Failed),
        HostRunState::Working | HostRunState::NeedsApproval | HostRunState::NeedsInput => None,
    }
}

/// `createChildChatWorkLedger(deps)`.
#[derive(Clone)]
pub struct ChildChatWorkLedger {
    ports: Arc<dyn ChildChatWorkPorts>,
}

impl ChildChatWorkLedger {
    pub fn new(ports: Arc<dyn ChildChatWorkPorts>) -> Self {
        Self { ports }
    }

    /// Whether the chat still has work that ends by itself, news of it on its way, or an active run.
    /// Asked in the order work is handed on, so nothing slips by between two questions.
    pub async fn has_blocking_work(&self, chat_id: &str) -> bool {
        self.ports.has_blocking_job(chat_id)
            || self.ports.helpers(chat_id).await.iter().any(|helper| helper.active)
            || self.ports.has_pending_helper_notice(chat_id)
            || self.ports.has_pending_notice(chat_id)
            || self.active_run(chat_id).is_some()
    }

    /// The chat's run that has not ended, if any.
    pub fn active_run(&self, chat_id: &str) -> Option<HostRunSummary> {
        self.ports.current_run(chat_id).filter(|run| !run.state.is_terminal())
    }

    /// The run, active or recently ended.
    pub fn run_summary(&self, run_id: &str) -> Option<HostRunSummary> {
        self.ports.run_summary(run_id)
    }

    pub(super) fn subscribe(&self, listener: Arc<dyn Fn(ChildChatWorkChange) + Send + Sync>) {
        self.ports.subscribe(listener);
    }

    pub(super) fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        self.ports.spawn(Box::pin(task));
    }

    /// Stops the chat's active run (and `run_id`, when that is another active one), its helpers and
    /// all its jobs, in this order. Whether anything was stopped.
    pub async fn stop_chat_work(&self, chat_id: &str, run_id: Option<&str>) -> bool {
        let mut stopped = false;
        let mut runs: Vec<String> = self.active_run(chat_id).map(|run| run.run_id).into_iter().collect();
        if let Some(run) = run_id.and_then(|id| self.run_summary(id))
            && run.chat_id == chat_id
            && !run.state.is_terminal()
            && !runs.contains(&run.run_id)
        {
            runs.push(run.run_id);
        }
        for run in runs {
            stopped |= self.ports.cancel_run(chat_id, &run).await;
        }

        stopped |= self.ports.has_pending_helper_notice(chat_id);
        for helper in self.ports.helpers(chat_id).await {
            if helper.active || !helper.told {
                self.ports.mark_helper_stopped_by_caller(chat_id, &helper).await;
            }
            if helper.active {
                stopped |= self.ports.stop_helper(chat_id, &helper).await;
                // Only an ended helper is saved as told, so the next launch doesn't tell of it either.
                self.ports.mark_helper_stopped_by_caller(chat_id, &helper).await;
            }
        }
        self.ports.abort_helpers(chat_id);

        stopped |= self.ports.has_running_job(chat_id);
        self.ports.stop_jobs(chat_id).await;
        stopped
    }
}
