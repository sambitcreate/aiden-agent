//! The background work of started chats, read and stopped where the desktop keeps it
//! (`child-chats-main.ts`'s `createChildChatWorkLedger` ports).

use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use aiden_chat_orchestration::background_jobs::{BackgroundJobs, JobEndReason, JobState};
use aiden_chat_orchestration::child_chats::work_ledger::{
    ChildChatHelper, ChildChatWorkChange, ChildChatWorkPorts, WorkTask,
};
use aiden_chat_orchestration::host_runs::{HostRunRegistry, HostRunSummary};
use aiden_chat_orchestration::notice_delivery::NoticesOnTheWay;
use async_trait::async_trait;
use tokio::sync::oneshot;

use super::ChildChatEvent;
use crate::app::{AppEvent, UiEvent, UiSender};
use crate::subagents_ui::{DesktopBackgroundHost, DesktopSubagentRuntime, existing_host};

type WorkListener = Arc<dyn Fn(ChildChatWorkChange) + Send + Sync>;

struct Sources {
    jobs: Arc<BackgroundJobs>,
    subagents: Weak<DesktopSubagentRuntime>,
}

pub struct DesktopChildWork {
    host_runs: Arc<HostRunRegistry>,
    /// Every notice from the event it tells of until its chat has it.
    pub notices: Arc<NoticesOnTheWay>,
    ui: UiSender,
    /// The background runtime, once the app has one.
    pub(super) runtime: Arc<Mutex<Option<tokio::runtime::Handle>>>,
    sources: OnceLock<Sources>,
    listeners: Mutex<Vec<WorkListener>>,
}

impl DesktopChildWork {
    pub fn new(host_runs: Arc<HostRunRegistry>, ui: UiSender) -> Arc<Self> {
        let this = Arc::new(Self {
            host_runs,
            notices: Arc::default(),
            ui,
            runtime: Arc::default(),
            sources: OnceLock::new(),
            listeners: Mutex::default(),
        });
        let work = Arc::downgrade(&this);
        // Kept for as long as the registry lives.
        drop(this.host_runs.on_change(Arc::new(move |run, _removed| {
            if let Some(work) = work.upgrade() {
                work.tell(&ChildChatWorkChange::Run(run.clone()));
            }
        })));
        this.notices.on_change(this.work_listener());
        this
    }

    /// Connects the chats' jobs and helpers. Once, at startup.
    pub fn connect(self: &Arc<Self>, jobs: &Arc<BackgroundJobs>, subagents: &Arc<DesktopSubagentRuntime>) {
        jobs.on_chat_change(self.work_listener());
        subagents.on_helper_work(self.work_listener());
        drop(self.sources.set(Sources { jobs: Arc::clone(jobs), subagents: Arc::downgrade(subagents) }));
    }

    fn work_listener(self: &Arc<Self>) -> Arc<dyn Fn(&str) + Send + Sync> {
        let work = Arc::downgrade(self);
        Arc::new(move |chat_id| {
            if let Some(work) = work.upgrade() {
                work.tell(&ChildChatWorkChange::Work { chat_id: chat_id.to_owned() });
            }
        })
    }

    fn tell(&self, change: &ChildChatWorkChange) {
        let listeners = self.listeners.lock().unwrap_or_else(PoisonError::into_inner).clone();
        for listener in listeners {
            listener(change.clone());
        }
    }

    fn jobs(&self) -> Option<&Arc<BackgroundJobs>> {
        self.sources.get().map(|sources| &sources.jobs)
    }

    fn subagents(&self) -> Option<Arc<DesktopSubagentRuntime>> {
        self.sources.get()?.subagents.upgrade()
    }

    fn helper_host(&self) -> Option<Arc<DesktopBackgroundHost>> {
        existing_host(self.subagents()?.as_ref())
    }
}

#[async_trait]
impl ChildChatWorkPorts for DesktopChildWork {
    fn has_blocking_job(&self, chat_id: &str) -> bool {
        self.jobs().is_some_and(|jobs| jobs.has_blocking(chat_id))
    }

    fn has_running_job(&self, chat_id: &str) -> bool {
        self.jobs().is_some_and(|jobs| jobs.list(chat_id).iter().any(|job| job.state == JobState::Running))
    }

    async fn helpers(&self, chat_id: &str) -> Vec<ChildChatHelper> {
        match self.helper_host() {
            Some(host) => host.chat_helpers(chat_id).await,
            None => Vec::new(),
        }
    }

    fn has_pending_helper_notice(&self, chat_id: &str) -> bool {
        self.helper_host().is_some_and(|host| host.has_pending_notice(chat_id))
    }

    fn has_pending_notice(&self, chat_id: &str) -> bool {
        self.notices.has_pending(chat_id)
    }

    fn current_run(&self, chat_id: &str) -> Option<HostRunSummary> {
        self.host_runs.current_run_for_chat(chat_id)
    }

    fn run_summary(&self, run_id: &str) -> Option<HostRunSummary> {
        self.host_runs.summary(run_id)
    }

    fn subscribe(&self, listener: WorkListener) {
        self.listeners.lock().unwrap_or_else(PoisonError::into_inner).push(listener);
    }

    fn spawn(&self, task: WorkTask) {
        let handle = tokio::runtime::Handle::try_current()
            .ok()
            .or_else(|| self.runtime.lock().unwrap_or_else(PoisonError::into_inner).clone());
        if let Some(handle) = handle {
            handle.spawn(task);
        }
    }

    async fn cancel_run(&self, chat_id: &str, run_id: &str) -> bool {
        let (reply, answer) = oneshot::channel();
        self.ui.send(UiEvent::App(AppEvent::ChildChats(ChildChatEvent::CancelTurn {
            chat_id: chat_id.to_owned(),
            run_id: run_id.to_owned(),
            reply,
        })));
        matches!(answer.await, Ok(Ok(true)))
    }

    async fn mark_helper_stopped_by_caller(&self, chat_id: &str, helper: &ChildChatHelper) {
        if let Some(host) = self.helper_host() {
            host.mark_stopped_by_caller(chat_id, helper).await;
        }
    }

    async fn stop_helper(&self, chat_id: &str, helper: &ChildChatHelper) -> bool {
        let Some(host) = self.helper_host() else { return false };
        let stopped = host.stop_for_chat(chat_id, &helper.workspace_id, &helper.run_id).await;
        matches!(stopped, Ok(Some((true, _))))
    }

    fn abort_helpers(&self, chat_id: &str) {
        if let Some(subagents) = self.subagents() {
            subagents.runtime_registry().abort_chat_now(chat_id);
        }
    }

    async fn stop_jobs(&self, chat_id: &str) {
        let Some(jobs) = self.jobs().cloned() else { return };
        let chat_id = chat_id.to_owned();
        let stopping = tokio::task::spawn_blocking(move || jobs.stop_chat(&chat_id, JobEndReason::Agent, false));
        drop(stopping.await);
    }
}
