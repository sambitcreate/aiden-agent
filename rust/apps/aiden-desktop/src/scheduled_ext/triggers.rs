//! The desktop's ports for tasks that run when something happens
//! (`main/services/scheduled-task-triggers-main.ts`): the schedule store and service, page and
//! script checks, JavaScript checks, connected apps, link secrets, MCP push events and the cards
//! a paused or dropped task leaves in its chat.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_chat_orchestration::mcp::McpManager;
use aiden_core::Clock;
use aiden_schedule::chat_delivery::{AgentNoticeTone, LandingCard, TaskRunChatDelivery};
use aiden_schedule::codemode::ScheduledCodemodeOutcome;
use aiden_schedule::codemode_triggers::{CodemodeCheckRequest, TaskCompletion};
use aiden_schedule::mcp_events::{McpEventSubscribe, McpEventSubscription};
use aiden_schedule::service::{ScheduleServiceCore, ScheduledRunTrigger as CoreRunTrigger};
use aiden_schedule::trigger::ScheduledTaskTrigger;
use aiden_schedule::{ScheduleStore, ScheduledRun, ScheduledTask, ScheduledTaskPermission};
use async_trait::async_trait;

use super::codemode_tools::DesktopChecks;
use super::mcp_push_driver::subscribe_open_connection;
use crate::app::UiSender;
use crate::schedule_runtime::{ScheduleUiEvent, ready_workspace_folder, send};

/// TS `recordInLandingChat`: a card in the chat the task's runs land in.
pub(crate) async fn land_card(
    delivery: &TaskRunChatDelivery,
    task: &ScheduledTask,
    tone: AgentNoticeTone,
    summary: &str,
    text: String,
    must_save: bool,
) -> Result<(), String> {
    let card = LandingCard { tone, summary: summary.to_owned(), text };
    delivery.record_in_landing_chat(task, card, must_save).await.map(drop)
}

/// TS `released`: no check state and no link signing secret stay behind.
fn release_task(state_dir: &Path, key_store: &aiden_secrets::provider_keys::ProviderKeyStore, task_id: &str) {
    drop(std::fs::remove_file(state_dir.join(aiden_schedule::triggers_runtime::task_check_state_file_name(task_id))));
    drop(key_store.delete_key(&crate::scheduled::link_secret_key(task_id)));
}

/// The watch triggers' ports: the schedule store, the run path every task run takes, the
/// person-set or public-only page fetch, the reviewed script, and the private check state.
pub(crate) struct DesktopTriggerDeps {
    pub(crate) core: Arc<ScheduleServiceCore>,
    pub(crate) store: Arc<ScheduleStore>,
    /// The checks scheduled tasks run without a model, and what a task's folder is.
    pub(crate) checks: Arc<DesktopChecks>,
    pub(crate) mcp: Arc<McpManager>,
    pub(crate) delivery: Arc<TaskRunChatDelivery>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) ui: UiSender,
    pub(crate) state_dir: PathBuf,
    /// The connected-app Find sources/check module (`taskConnectorTriggers`).
    pub(crate) connectors: Arc<aiden_schedule::connector_trigger::TaskConnectorTriggers>,
    /// Encrypted key store holding each link's signing secret.
    pub(crate) key_store: Arc<aiden_secrets::provider_keys::ProviderKeyStore>,
}

#[async_trait]
impl aiden_schedule::triggers_runtime::TriggerRuntimeDeps for DesktopTriggerDeps {
    async fn list_tasks(&self) -> Vec<ScheduledTask> {
        self.store.list().await.into_iter().filter(|t| t.bot_id.is_none()).collect()
    }

    /// TS `pauseTask`: the task turns off with why.
    async fn pause_task(&self, task_id: &str, reason: &str) -> Result<(), String> {
        let last_error = if reason.is_empty() { "Paused.".to_owned() } else { format!("Paused: {reason}") };
        let patch = aiden_schedule::store::RuntimePatch {
            enabled: Some(false),
            last_error: Some(Some(last_error.chars().take(4_096).collect())),
            ..Default::default()
        };
        self.store.update_runtime(task_id, patch).await?;
        send(&self.ui, ScheduleUiEvent::Changed);
        Ok(())
    }

    /// TS `paused`: a failure card in the task's landing chat.
    async fn notify_paused(&self, task: &ScheduledTask, error: &str, after_failures: bool) {
        if after_failures {
            let reason = if error.is_empty() { String::new() } else { format!(": {error}") };
            let patch = aiden_schedule::store::RuntimePatch {
                last_error: Some(Some(format!("Paused after 3 failed checks{reason}").chars().take(4_096).collect())),
                ..Default::default()
            };
            drop(self.store.update_runtime(&task.id, patch).await);
        }
        let (summary, text) = if after_failures {
            let what = if matches!(&task.trigger, Some(ScheduledTaskTrigger::Connector { .. })) {
                "Check the connected app in Settings → Skills & Connectors → Connectors"
            } else {
                "Check the address or script"
            };
            let reason = if error.is_empty() { String::new() } else { format!(" ({error})") };
            let text = format!(
                "Scheduled task \"{}\" was paused: its watch failed 3 times in a row{reason}. {what}, then turn the task back on.",
                task.name
            );
            ("Paused after 3 failed checks", text)
        } else {
            let reason = if error.is_empty() { "its source couldn't be checked." } else { error };
            ("Paused", format!("Scheduled task \"{}\" was paused: {reason} Then turn the task back on.", task.name))
        };
        drop(land_card(&self.delivery, task, AgentNoticeTone::Failure, summary, text, false).await);
        send(&self.ui, ScheduleUiEvent::Changed);
    }

    /// TS `dropped(task, card)`: the card lands in the task's chat (`recordInLandingChat`,
    /// `mustSave`): a card that wasn't saved is an error, so a retries notice is tried again.
    async fn dropped(&self, task: &ScheduledTask, summary: &str, text: &str) -> Result<(), String> {
        let saved = land_card(&self.delivery, task, AgentNoticeTone::Info, summary, text.to_owned(), true).await;
        send(&self.ui, ScheduleUiEvent::Changed);
        saved
    }

    /// TS `findRun` (`scheduleStore.runById`): a replayed event whose run was already recorded.
    async fn find_run(&self, task_id: &str, run_id: &str) -> Option<ScheduledRun> {
        self.store.run_by_id(task_id, run_id).await
    }

    /// TS `scheduleService.runEvent`: a watch fire runs through the same path as any run, while
    /// scheduled tasks are on, and is recorded with the task's runs.
    async fn run_event(
        &self,
        task_id: &str,
        event: aiden_schedule::triggers_runtime::TriggerEvent,
        run_id: &str,
    ) -> Result<ScheduledRun, String> {
        let trigger = CoreRunTrigger::Event { event_id: event.event_id, source: event.source, payload: event.payload };
        let run = self.core.run_event(task_id, trigger, run_id).await.map_err(|error| match error {
            aiden_schedule::service::DispatchError::Ineligible { message, .. } => {
                format!("{INELIGIBLE_TRIGGER_ERROR}{message}")
            }
            other => other.message().to_owned(),
        })?;
        send(&self.ui, ScheduleUiEvent::Changed);
        Ok(run)
    }

    /// Connected-app checks (`scheduled-task-connector-trigger.ts`): through the open connection
    /// only, never connecting or signing in.
    async fn connector_check(
        &self,
        task: &ScheduledTask,
        source: Option<&aiden_schedule::connector_trigger::TaskConnectorSource>,
        baseline: Option<&aiden_schedule::connector_trigger::ConnectorWatchBaseline>,
    ) -> aiden_schedule::connector_trigger::ConnectorCheckOutcome {
        self.connectors.check(task, source, baseline).await
    }

    /// TS `released`: a task that stopped being a script watch leaves no private check state;
    /// a task that stopped being a link leaves no signing secret.
    fn released(&self, task_id: &str) {
        release_task(&self.state_dir, &self.key_store, task_id);
    }

    /// A link's signing secret (`aiden-internal:task-hook:<taskId>`).
    async fn link_secret(&self, task_id: &str) -> Option<String> {
        self.key_store.get_key(&crate::scheduled::link_secret_key(task_id)).map(|value| value.to_string())
    }

    /// A link's log line or a drop changed: refresh the Scheduled view (`schedule:updated`).
    fn changed(&self, _task_id: &str) {
        send(&self.ui, ScheduleUiEvent::Changed);
    }

    fn on_error(&self, message: &str) {
        eprintln!("schedule: {message}");
    }

    /// TS `markTaskNeedsSource`: a connected-app task that is on without a bound source says so.
    async fn needs_source(&self, task_id: &str) {
        if let Some(task) = self.store.get(task_id).await
            && task.last_error.as_deref() != Some(aiden_schedule::trigger::TASK_CONNECTOR_NEEDS_SOURCE)
        {
            let patch = aiden_schedule::store::RuntimePatch {
                enabled: None,
                last_error: Some(Some(aiden_schedule::trigger::TASK_CONNECTOR_NEEDS_SOURCE.to_owned())),
                ..Default::default()
            };
            drop(self.store.update_runtime(task_id, patch).await);
            send(&self.ui, ScheduleUiEvent::Changed);
        }
    }

    fn is_ineligible_error(&self, error: &str) -> bool {
        error.starts_with(INELIGIBLE_TRIGGER_ERROR)
    }

    /// TS `fetchBotWatchUrl`: one GET; a watch Aiden proposed reaches only public addresses.
    async fn fetch_url(&self, url: &str, public_only: bool) -> aiden_schedule::triggers_runtime::WatchFetchOutcome {
        use aiden_schedule::triggers_runtime::WatchFetchOutcome;
        use aiden_web::public_only::{PublicOnlyFetch, PublicOnlyFetchSurface};
        let url = url.to_owned();
        let fetched = tokio::task::spawn_blocking(move || {
            let fetch = PublicOnlyFetch::new(PublicOnlyFetchSurface::Task);
            let fetch = if public_only { fetch } else { fetch.with_is_private(Arc::new(|_| false)) };
            fetch.get(&url)
        })
        .await;
        match fetched {
            Ok(Ok(response)) if (200..300).contains(&response.status) => WatchFetchOutcome::Ok(response.body),
            Ok(Ok(response)) => WatchFetchOutcome::Err(format!("The page answered {}.", response.status)),
            Ok(Err(error)) => WatchFetchOutcome::Err(error.to_string()),
            Err(_) => WatchFetchOutcome::Err("The check did not finish.".to_owned()),
        }
    }

    /// TS `resolveScript`: a script watch needs Full permission and its reviewed file, unchanged,
    /// in the task's project folder.
    async fn resolve_script(
        &self,
        task: &ScheduledTask,
        script: &str,
    ) -> Result<aiden_schedule::triggers_runtime::ResolvedWatchScript, String> {
        if task.permission != ScheduledTaskPermission::Full {
            return Err("A script watch needs Full permission.".to_owned());
        }
        let folder = ready_workspace_folder(&self.checks.stores, task.workspace_id.as_deref())?;
        aiden_schedule::script::assert_scheduled_script_binding(
            task.script_binding.as_ref(),
            Some(folder.as_deref()),
            Some(script),
        )?;
        let binding =
            task.script_binding.clone().ok_or_else(|| aiden_schedule::store::SCRIPT_REVIEW_REQUIRED.to_owned())?;
        let path = PathBuf::from(&binding.file.path);
        let cwd = folder.unwrap_or_else(|| path.parent().map(Path::to_path_buf).unwrap_or_default());
        Ok(aiden_schedule::triggers_runtime::ResolvedWatchScript { path, cwd, binding: Some(binding) })
    }

    /// Off (the switch or a quit) closes every link and stops every check.
    fn is_active(&self) -> bool {
        self.core.try_is_active()
    }

    async fn check_state_dir(&self) -> PathBuf {
        self.state_dir.clone()
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.clock.now_ms()).unwrap_or(0)
    }

    /// TS `runCodemode`: a JavaScript watch or event filter, with the task's own tools.
    async fn run_codemode(&self, check: CodemodeCheckRequest) -> ScheduledCodemodeOutcome {
        self.checks.run_watch(check).await
    }

    /// TS `completeTask` (`scheduleService.completeTask`).
    async fn complete_task(
        &self,
        task_id: &str,
        reason: TaskCompletion,
        expected_updated_at: i64,
    ) -> Result<bool, String> {
        self.core.complete_task(task_id, Some(reason.as_str()), Some(expected_updated_at)).await
    }

    /// TS `subscribeMcpEvent`: through an open connection only, held open while the task listens.
    async fn subscribe_mcp_event(
        &self,
        subscribe: McpEventSubscribe,
    ) -> Result<Option<Arc<dyn McpEventSubscription>>, String> {
        let clock = Arc::clone(&self.clock);
        subscribe_open_connection(&self.mcp, subscribe, Arc::new(move || clock.now_ms())).await
    }

    /// On the app's clock, so a JavaScript check that came due while the computer slept runs at once.
    fn set_timer(&self, run: Box<dyn FnOnce() + Send>, ms: u64) {
        let clock = Arc::clone(&self.clock);
        tokio::spawn(async move {
            super::wait_on_clock(clock.as_ref(), std::time::Duration::from_millis(ms)).await;
            run();
        });
    }
}

/// A run `run_event` refused because the task is gone, paused, off or has no trigger (TS
/// `ScheduledTaskIneligible`): the event is dropped, never retried.
const INELIGIBLE_TRIGGER_ERROR: &str = "ineligible:";

/// The persisted trigger book's task half (`scheduled-task-triggers-main.ts`'s `triggerStore`).
pub(crate) struct DesktopBookTasks {
    pub(crate) store: Arc<ScheduleStore>,
    pub(crate) ui: UiSender,
    pub(crate) state_dir: PathBuf,
    pub(crate) key_store: Arc<aiden_secrets::provider_keys::ProviderKeyStore>,
}

#[async_trait]
impl aiden_schedule::trigger_book::TriggerBookTasks for DesktopBookTasks {
    async fn list(&self) -> Vec<ScheduledTask> {
        self.store.list().await
    }

    /// TS `pauseTask`: the task turns off with why (`Paused after 3 failed checks: …`).
    async fn pause(&self, task_id: &str, reason: &str, after_failures: bool) -> Result<(), String> {
        let prefix = if after_failures { "Paused after 3 failed checks" } else { "Paused" };
        let last_error = if reason.is_empty() { format!("{prefix}.") } else { format!("{prefix}: {reason}") };
        let patch = aiden_schedule::store::RuntimePatch {
            enabled: Some(false),
            last_error: Some(Some(last_error.chars().take(4_096).collect())),
            ..Default::default()
        };
        self.store.update_runtime(task_id, patch).await?;
        send(&self.ui, ScheduleUiEvent::Changed);
        Ok(())
    }

    /// TS `released`: a task that stopped being a link or script task leaves no check state and
    /// no link signing secret.
    fn released(&self, task_id: &str) {
        release_task(&self.state_dir, &self.key_store, task_id);
    }
}
