//! Scheduled tasks run in the desktop app (TS `schedule-service.ts`, `schedule-service-core.ts`,
//! `schedule-execution.ts`, `schedule-chat-delivery.ts`, `scheduled-generation-policy.ts`,
//! `schedule-tool.ts` registration).
//!
//! - [`start`] (from `App::start`, once the tokio runtime exists) builds the
//!   [`ScheduleServiceCore`] over the profile's `schedules.json`, applies the kill switch
//!   (`settings.scheduledTasksEnabled`), arms every enabled timer task and starts the timer: it
//!   fires each task on its cron in the task's timezone, runs the fires a sleep or restart missed
//!   through the catch-up queue (two at a time, three seconds apart; a chat task's fire more than
//!   12 hours late is recorded skipped), and stops with the app ([`ScheduleRuntime`]'s `Drop`).
//! - A run lands in its chat through [`TaskRunChatDelivery`]: in the chat the task was made in
//!   (`post_in_chat`) as a "Scheduled task" notice the answer follows, otherwise in the task's own
//!   chat. The model turn is an ordinary desktop turn ([`App::start_turn_with`] /
//!   [`App::start_turn_with_notice`]) on the task's model, with the task's tool policy
//!   ([`scheduled_generation_tool_policy`]): `schedule_task` withheld, `web_search` only with a
//!   grant, read-only tasks without approval tools, MCP only for the servers bound to a full task.
//!   Its approval cards land in the chat like any desktop turn's.
//! - Script tasks run through `aiden_schedule::script` (`run_bound_scheduled_script`).
//! - Every run is recorded in `schedule-runs.json` (50 per task) and notifies per `task.notify`.
//! - Ordinary desktop turns declare `schedule_task` ([`schedule_task_tool`]); its non-list actions
//!   ask through the chat's approval card ([`review_schedule_tool_call`]).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use aiden_chat_orchestration::{ApprovalAsk, ApprovalNeed};
use aiden_config::PortableConfigStores;
use aiden_core::Clock;
use aiden_json::Value as JsonValue;
use aiden_schedule::chat_delivery::{
    AdmittedTaskTurn, AdmittedTurnHandle, AgentNoticeOutcome, AgentNoticePost, TaskRunChat, TaskRunChatDelivery,
    TaskRunChatDeliveryDeps, TaskRunDeliveryOptions, TaskRunExecution, TaskRunOutcome,
};
use aiden_schedule::execution_policy::{ScheduledGenerationToolPolicy, scheduled_generation_tool_policy};
use aiden_schedule::service::{
    MANUAL_RUN_ID_PREFIX, ScheduleExecutionPort, ScheduleServiceCore, ScheduleServiceEvents,
    ScheduledRunTrigger as CoreRunTrigger, ServiceMutationOptions,
};
use aiden_schedule::tool::{
    SCHEDULE_TOOL_NAME, ScheduleTaskTool, ScheduleToolAccess, ScheduleToolDependencies, ToolAppSettings, ToolMcpServer,
    ToolMcpServerAuthority, ToolMcpServerDetails, ToolModelSelection, ToolSelectionProvider, ToolWorkspace,
    prepare_standard_schedule_approval_in,
};
use aiden_schedule::{
    ScheduleStore, ScheduledRun, ScheduledRunResult, ScheduledScriptBinding, ScheduledTask, ScheduledTaskInput,
    ScheduledTaskMode, ScheduledTaskPermission, format_scheduled_task_cadence, format_scheduled_task_trigger_label,
    is_silent_assistant_schedule_response,
};
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::{Notify, oneshot, watch};

use crate::app::{App, AppEvent, UiEvent, UiSender};

/// How often the timer looks at the clock. A wall-clock check (not a sleeping timer) so a fire
/// that came due while the computer slept runs as soon as it wakes.
const TIMER_TICK: Duration = Duration::from_millis(250);
/// TS `waitForChatIdleWithin` polls; this build asks the UI thread at this cadence.
const IDLE_POLL: Duration = Duration::from_millis(250);

// ── Registries the turn path reads off the UI thread ─────────────────────────────────────────

/// The running scheduler of each open profile (by `userData`), for the turn tools and approvals.
static SCHEDULERS: LazyLock<Mutex<HashMap<PathBuf, Arc<SchedulerHandle>>>> = LazyLock::new(Default::default);
/// The tool policy of each chat's live scheduled turn (`scheduledGenerationSurface` options).
static TURN_POLICIES: LazyLock<Mutex<HashMap<String, ScheduledGenerationToolPolicy>>> = LazyLock::new(Default::default);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the turn tools and the approval gate need from a profile's scheduler.
pub(crate) struct SchedulerHandle {
    pub(crate) core: Arc<ScheduleServiceCore>,
    pub(crate) store: Arc<ScheduleStore>,
    pub(crate) handle: tokio::runtime::Handle,
    pub(crate) stores: Arc<PortableConfigStores>,
    pub(crate) mcp: Arc<aiden_chat_orchestration::mcp::McpManager>,
    pub(crate) chats: Arc<aiden_chats::ChatStore>,
    pub(crate) rearm: Arc<Notify>,
    pub(crate) ui: UiSender,
    /// NOTE DS-sched: the window's `scheduledTaskApplicationService` (`main/handlers/scheduled-tasks.ts`
    /// over `scheduled-task-application-service.ts`), shared by the Scheduled view and its editor.
    pub(crate) app: aiden_schedule::application::ScheduledTaskApplicationService,
    /// The profile's home directory (`os.homedir()` for script lookup).
    pub(crate) home: PathBuf,
    /// The app clock (manual run ids).
    pub(crate) clock: Arc<dyn aiden_core::Clock>,
    /// NOTE DS-trig: the window's watch/connected-app triggers (`createScheduledTaskTriggers`,
    /// over the profile's `scheduled-task-triggers.json`). Shared by the editor's save path.
    pub(crate) triggers: Arc<aiden_schedule::triggers_runtime::ScheduledTaskTriggers>,
    /// The foreground Find sources step and the saved sources' checks (`taskConnectorTriggers`).
    pub(crate) connectors: Arc<aiden_schedule::connector_trigger::TaskConnectorTriggers>,
    /// Wakes the watch driver to re-read the book (a bound source checks right away).
    pub(crate) trigger_rearm: Arc<Notify>,
}

fn scheduler_for_stores(stores: &PortableConfigStores) -> Option<Arc<SchedulerHandle>> {
    let user_data = stores.local.path().ok()?.parent()?.to_path_buf();
    lock(&SCHEDULERS).get(&user_data).cloned()
}

/// NOTE R-remote/F5: the running scheduler for the Remote schedules port (looked up per call, so
/// a phone request before the scheduler started gets a clear refusal).
pub(crate) fn scheduler_for(stores: &PortableConfigStores) -> Option<Arc<SchedulerHandle>> {
    scheduler_for_stores(stores)
}

/// Runs `fut` to completion from sync code on or off the runtime's worker threads.
pub(crate) fn block_on<F: std::future::Future>(handle: &tokio::runtime::Handle, fut: F) -> F::Output {
    if tokio::runtime::Handle::try_current().is_ok() {
        tokio::task::block_in_place(|| handle.block_on(fut))
    } else {
        handle.block_on(fut)
    }
}

/// The scheduled tool policy of `chat_id`'s live scheduled turn, if one is running.
pub(crate) fn turn_policy(chat_id: &str) -> Option<ScheduledGenerationToolPolicy> {
    lock(&TURN_POLICIES).get(chat_id).cloned()
}

/// `scheduledGenerationSurface(...)`: what a scheduled run's turn is started with. Nobody attends it
/// (`usageSource: "scheduled"`), and an automation the Assistant made runs in its own mode.
pub(crate) fn with_run_options(chat_id: &str, mut extra: aiden_json::Object) -> aiden_json::Object {
    if let Some(policy) = turn_policy(chat_id) {
        extra.insert("usageSource", "scheduled".into());
        extra.insert("scheduledRun", JsonValue::Bool(true));
        if let Some(mode) = policy.mode {
            extra.insert("mode", mode.into());
        }
    }
    extra
}

/// Drops the built-in tools the chat's live scheduled turn may not have.
pub(crate) fn apply_turn_tool_policy(chat_id: &str, tools: &mut Vec<Arc<dyn aiden_agent_core::AgentTool>>) {
    if let Some(policy) = turn_policy(chat_id) {
        tools.retain(|tool| policy.offers_tool(tool.name()));
    }
}

/// `createAssistantProjectTool`: the projects an automation may be bound to, names and ids only.
pub(crate) fn list_projects_tool(stores: &Arc<PortableConfigStores>) -> aiden_tools::seam::ToolSpec {
    use aiden_schedule::project_tool as project;
    let stores = Arc::clone(stores);
    let mut spec = aiden_tools::seam::ToolSpec::new(
        project::LIST_PROJECTS_TOOL_NAME,
        Arc::new(move |call, signal| {
            let cancelled = || signal.is_some_and(aiden_approvals::coordinator::AbortSignal::aborted);
            if cancelled() {
                return Err(aiden_tools::seam::ToolError::new("Project listing was cancelled."));
            }
            let local = stores.local.load().map_err(|error| aiden_tools::seam::ToolError::new(error.to_string()))?;
            let workspaces: Vec<Value> = local
                .get("workspaces")
                .and_then(JsonValue::as_array)
                .map(|all| all.iter().map(to_serde).collect())
                .unwrap_or_default();
            project::list_projects(&workspaces, &to_serde(&call.arguments))
                .map(|listed| aiden_tools::seam::ToolResult::text(listed.to_string()))
                .map_err(aiden_tools::seam::ToolError::new)
        }),
    );
    spec.label = project::LIST_PROJECTS_TOOL_LABEL.to_owned();
    spec.description = project::LIST_PROJECTS_TOOL_DESCRIPTION.to_owned();
    spec.parameters = aiden_json::json!({ "type": "object", "properties": {} });
    spec
}

// ── UI-thread events ─────────────────────────────────────────────────────────────────────────

/// How a scheduled model turn ended (`finishLlm`'s terminal payload).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnFinish {
    pub content: String,
    pub error: Option<String>,
    pub cancelled: bool,
}

/// Work the scheduler hands the UI thread (chats, turns and the window live there).
pub enum ScheduleUiEvent {
    /// `chatStore.get(chatId)`.
    ChatInfo { chat_id: String, reply: oneshot::Sender<Option<TaskRunChat>> },
    /// `chatStore.create({ id, title, workspaceId, providerId, model })` for a task's own chat.
    /// A durable create whose index repair stays indeterminate answers
    /// `ScheduledChatCreateError::ReconciliationRequired`, which keeps the minted identity.
    EnsureChat {
        chat_id: String,
        task: Box<ScheduledTask>,
        reply: oneshot::Sender<Result<String, aiden_schedule::ScheduledChatCreateError>>,
    },
    /// `chatStore.appendMessage` (a record-only notice, or a script/failure line).
    Append {
        chat_id: String,
        role: &'static str,
        content: String,
        notice: Option<Value>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Starts the task's model turn in `chat_id`; `reply` is `Ok(false)` when the chat is busy.
    StartTurn {
        task: Box<ScheduledTask>,
        chat_id: String,
        text: String,
        notice: Option<Value>,
        policy: Box<ScheduledGenerationToolPolicy>,
        reply: oneshot::Sender<Result<bool, String>>,
        finished: oneshot::Sender<TurnFinish>,
    },
    /// `llmClient.waitForChatIdle` probe.
    IsIdle { chat_id: String, reply: oneshot::Sender<bool> },
    /// The scheduler cancelled the task's run: stop its live turn.
    Cancel { task_id: String },
    /// A run finished: refresh the views (`schedule:updated`).
    Finished { task: Box<ScheduledTask>, run: Box<ScheduledRun> },
    /// TS `notify(task, error ?? output, chatId)` for a run that was neither silent, skipped nor
    /// cancelled: the notification is shown on the UI thread, where the window lives.
    Notify { task: Box<ScheduledTask>, body: String, chat_id: Option<String> },
    /// `schedule:updated`: refresh the views.
    Changed,
    /// A Run now the scheduler refused.
    RunNowFailed { message: String },
}

impl std::fmt::Debug for ScheduleUiEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Self::ChatInfo { .. } => "ChatInfo",
            Self::EnsureChat { .. } => "EnsureChat",
            Self::Append { .. } => "Append",
            Self::StartTurn { .. } => "StartTurn",
            Self::IsIdle { .. } => "IsIdle",
            Self::Cancel { .. } => "Cancel",
            Self::Finished { .. } => "Finished",
            Self::Notify { .. } => "Notify",
            Self::Changed => "Changed",
            Self::RunNowFailed { .. } => "RunNowFailed",
        };
        f.write_str(name)
    }
}

fn send(ui: &UiSender, event: ScheduleUiEvent) -> bool {
    ui.try_send(UiEvent::App(AppEvent::Scheduled(event)))
}

async fn ask<T>(ui: &UiSender, build: impl FnOnce(oneshot::Sender<T>) -> ScheduleUiEvent) -> Option<T> {
    let (tx, rx) = oneshot::channel();
    if !send(ui, build(tx)) {
        return None;
    }
    rx.await.ok()
}

// ── Desktop state ────────────────────────────────────────────────────────────────────────────

struct PendingTurn {
    task_id: String,
    stream_id: String,
    finished: oneshot::Sender<TurnFinish>,
}

/// The scheduler's desktop half, owned by `App::scheduled`.
#[derive(Default)]
pub(crate) struct ScheduleRuntime {
    pub(crate) scheduler: Option<Arc<SchedulerHandle>>,
    execution: Option<Arc<DesktopScheduleExecution>>,
    driver: Option<tokio::task::JoinHandle<()>>,
    /// NOTE R-sched-A1: the watch checks (`startScheduledTaskTriggers`).
    watch_driver: Option<tokio::task::JoinHandle<()>>,
    /// NOTE DS-trig: the runtime whose held timers and replayed receipts stop with the app.
    triggers: Option<Arc<aiden_schedule::triggers_runtime::ScheduledTaskTriggers>>,
    /// NOTE H1-webhooks: the loopback link listener and its link secret/state ports.
    pub(crate) hooks: Option<Arc<crate::scheduled::TaskHookService>>,
    pending: HashMap<String, PendingTurn>,
    model_override: Option<(String, aiden_feature_models::ModelSelection)>,
    /// Notifications shown for finished runs (`title`, `body`), newest last.
    pub(crate) notifications: Vec<(String, String)>,
    user_data: Option<PathBuf>,
}

impl ScheduleRuntime {
    /// Stops the timer and cancels every run (TS `scheduleService.stop()` at quit).
    pub(crate) fn stop(&mut self) {
        if let Some(driver) = self.driver.take() {
            driver.abort();
        }
        // `stopScheduledTaskTriggers`: no watch is checked after quit.
        if let Some(driver) = self.watch_driver.take() {
            driver.abort();
        }
        if let Some(triggers) = self.triggers.take() {
            triggers.stop();
        }
        // The port is free and no link answers after quit.
        if let Some(hooks) = self.hooks.take() {
            hooks.listener.stop();
        }
        if let Some(scheduler) = self.scheduler.take() {
            let core = Arc::clone(&scheduler.core);
            drop(scheduler.handle.spawn(async move { core.stop().await }));
        }
        if let Some(execution) = self.execution.take() {
            execution.cancel_all();
        }
        if let Some(user_data) = self.user_data.take() {
            lock(&SCHEDULERS).remove(&user_data);
        }
        for chat_id in self.pending.keys() {
            lock(&TURN_POLICIES).remove(chat_id);
        }
        self.pending.clear();
    }
}

impl Drop for ScheduleRuntime {
    fn drop(&mut self) {
        self.stop();
    }
}

/// TS `resolveProviderId` on the profile's store: a stored task's provider identity follows the
/// protected custom aliases in `config.json`, then the legacy Pi id migration.
fn install_provider_alias_resolver(store: &Arc<ScheduleStore>, stores: Arc<PortableConfigStores>) {
    store.set_provider_id_resolver(Arc::new(move |provider_id: Option<&str>| {
        let Some(id) = provider_id.filter(|id| !id.is_empty()) else {
            return Ok(provider_id.map(str::to_owned));
        };
        let aliases = stores
            .portable
            .load()
            .ok()
            .and_then(|document| document.get("providerIdAliases").and_then(aiden_json::Value::as_object).cloned());
        Ok(aliases
            .as_ref()
            .and_then(|aliases| aiden_config::guards::resolve_provider_alias(aliases, id))
            .or_else(|| aiden_schedule::store::migrate_legacy_pi_provider_id(Some(id))))
    }));
}

/// `scheduleService.start()` at launch: the store, the kill switch, armed timers and catch-up.
pub(crate) fn start(app: &mut App, handle: tokio::runtime::Handle) {
    if app.scheduled.runtime.scheduler.is_some() {
        return;
    }
    crate::hosts::scheduled::load_scheduled_settings(app);
    let store = Arc::clone(&app.scheduled.schedule_store);
    install_provider_alias_resolver(&store, Arc::clone(&app.services.stores));
    let ui = app.services.ui.clone();
    let clock = app.env.clock.clone();
    let delivery = Arc::new(DeliveryDeps {
        ui: ui.clone(),
        store: Arc::clone(&store),
        clock: clock.clone(),
        stores: Arc::clone(&app.services.stores),
        analytics: Arc::clone(&app.services.analytics),
        web_ready: web_search_ready_probe(app),
        cancels: Arc::default(),
    });
    let execution = Arc::new(DesktopScheduleExecution::new(
        ui.clone(),
        clock.clone(),
        app.env.ids.clone(),
        TaskRunChatDelivery::new(delivery.clone()),
        delivery,
    ));
    let core = Arc::new(ScheduleServiceCore::new(
        Arc::clone(&store),
        execution.clone(),
        Arc::new(DesktopScheduleEvents { ui: ui.clone() }),
    ));
    // NOTE(R-sched-D1): TS `verifyScriptBinding` — resuming a script task or script watch rechecks
    // its reviewed file in the task's project folder; without it the core fails closed.
    {
        let deps = Arc::clone(&execution.deps);
        core.set_script_verifier(Some(Arc::new(move |task: &aiden_schedule::types::ScheduledTask| {
            let folder = deps.task_workspace_folder(task)?;
            aiden_schedule::script::assert_scheduled_script_binding(
                task.script_binding.as_ref(),
                Some(folder.as_deref()),
                aiden_schedule::store::scheduled_task_script_name(task),
            )
        })));
    }
    let enabled = app.scheduled.settings_state.settings.enabled;
    {
        let core = Arc::clone(&core);
        block_on(&handle, async move {
            if !enabled {
                drop(core.set_global_enabled(false).await);
            }
            drop(core.start().await);
        });
    }
    let rearm = Arc::new(Notify::new());
    let application = crate::remote_schedules::desktop_schedule_app(
        Arc::clone(&app.services.stores),
        ui.clone(),
        app.paths.home.clone(),
    );
    let state_dir = app.paths.user_data.join("scheduled-task-check-state");
    let trigger_now: Arc<dyn Fn() -> u64 + Send + Sync> = {
        let clock = clock.clone();
        Arc::new(move || u64::try_from(clock.now_ms()).unwrap_or(0))
    };
    let watch_rearm = Arc::new(Notify::new());
    let key_store = Arc::clone(&app.services.provider_services.key_store);
    let book_tasks: Arc<dyn aiden_schedule::trigger_book::TriggerBookTasks> = Arc::new(DesktopBookTasks {
        store: Arc::clone(&store),
        ui: ui.clone(),
        state_dir: state_dir.clone(),
        key_store: Arc::clone(&key_store),
    });
    let trigger_store =
        aiden_schedule::triggers_runtime::file_trigger_store(&app.paths.user_data, book_tasks, trigger_now);
    // Find sources and the saved sources' checks (`createTaskConnectorTriggers` over the open
    // connections only; it never connects or signs in).
    let connectors =
        Arc::new(aiden_schedule::connector_trigger::TaskConnectorTriggers::new(Arc::new(DesktopConnectorPorts {
            mcp: Arc::clone(&app.services.mcp),
            clock: clock.clone(),
        })));
    let link_dir = state_dir.clone();
    let triggers_deps = Arc::new(DesktopTriggerDeps {
        core: Arc::clone(&core),
        store: Arc::clone(&store),
        execution: Arc::clone(&execution),
        clock: clock.clone(),
        ui: ui.clone(),
        state_dir,
        connectors: Arc::clone(&connectors),
        key_store: Arc::clone(&key_store),
    });
    let triggers = {
        let deps: Arc<dyn aiden_schedule::triggers_runtime::TriggerRuntimeDeps> = triggers_deps.clone();
        Arc::new(aiden_schedule::triggers_runtime::ScheduledTaskTriggers::with_store(deps, trigger_store))
    };
    let hooks =
        crate::scheduled::start_hook_service(&handle, &link_dir, Arc::clone(&triggers), key_store, Arc::clone(&store));
    let scheduler = Arc::new(SchedulerHandle {
        core: Arc::clone(&core),
        store,
        handle: handle.clone(),
        stores: Arc::clone(&app.services.stores),
        mcp: Arc::clone(&app.services.mcp),
        chats: Arc::clone(&app.services.chats),
        rearm: Arc::clone(&rearm),
        ui,
        app: application,
        home: app.paths.home.clone(),
        clock: clock.clone(),
        triggers: Arc::clone(&triggers),
        connectors,
        trigger_rearm: Arc::clone(&watch_rearm),
    });
    let watch_driver = handle.spawn(drive_watches(Arc::clone(&triggers), triggers_deps, watch_rearm));
    let driver = handle.spawn(drive_timers(core, clock, rearm));
    lock(&SCHEDULERS).insert(app.paths.user_data.clone(), Arc::clone(&scheduler));
    let runtime = &mut app.scheduled.runtime;
    runtime.user_data = Some(app.paths.user_data.clone());
    runtime.scheduler = Some(scheduler);
    runtime.execution = Some(execution);
    runtime.driver = Some(driver);
    runtime.watch_driver = Some(watch_driver);
    runtime.triggers = Some(triggers);
    runtime.hooks = hooks;
    refresh_tasks(app);
}

// ── Watch triggers (`scheduled-task-triggers-main.ts`) ───────────────────────────────────────

/// The watch triggers' ports: the schedule store, the run path every task run takes, the
/// person-set or public-only page fetch, the reviewed script, and the private check state.
struct DesktopTriggerDeps {
    core: Arc<ScheduleServiceCore>,
    store: Arc<ScheduleStore>,
    execution: Arc<DesktopScheduleExecution>,
    clock: Arc<dyn Clock>,
    ui: UiSender,
    state_dir: PathBuf,
    /// The connected-app Find sources/check module (`taskConnectorTriggers`).
    connectors: Arc<aiden_schedule::connector_trigger::TaskConnectorTriggers>,
    /// Encrypted key store holding each link's signing secret.
    key_store: Arc<aiden_secrets::provider_keys::ProviderKeyStore>,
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
        let text = if after_failures {
            let what = if matches!(&task.trigger, Some(aiden_schedule::trigger::ScheduledTaskTrigger::Connector { .. }))
            {
                "Check the connected app in Settings → Connectors"
            } else {
                "Check the address or script"
            };
            format!(
                "Scheduled task \"{}\" was paused: its watch failed 3 times in a row{}. {what}, then turn the task back on.",
                task.name,
                if error.is_empty() { String::new() } else { format!(" ({error})") }
            )
        } else {
            format!(
                "Scheduled task \"{}\" was paused: {} Then turn the task back on.",
                task.name,
                if error.is_empty() { "its source couldn't be checked." } else { error }
            )
        };
        if let Some(chat_id) = task.origin_chat_id.clone().or_else(|| task.chat_id.clone()) {
            drop(
                ask(&self.ui, |reply| ScheduleUiEvent::Append {
                    chat_id,
                    role: "assistant",
                    content: text,
                    notice: None,
                    reply,
                })
                .await,
            );
        }
        send(&self.ui, ScheduleUiEvent::Changed);
    }

    /// TS `dropped(task, card)`: the card lands in the task's chat (`recordInLandingChat`,
    /// `mustSave`): a card that wasn't saved is an error, so a retries notice is tried again.
    async fn dropped(&self, task: &ScheduledTask, summary: &str, text: &str) -> Result<(), String> {
        let Some(chat_id) = task.origin_chat_id.clone().or_else(|| task.chat_id.clone()) else {
            return Ok(());
        };
        let saved = ask(&self.ui, |reply| ScheduleUiEvent::Append {
            chat_id,
            role: "assistant",
            content: format!("{summary}\n\n{text}"),
            notice: None,
            reply,
        })
        .await;
        send(&self.ui, ScheduleUiEvent::Changed);
        saved.unwrap_or_else(|| Err("The card couldn't be saved.".to_owned()))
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
        let file = self.state_dir.join(aiden_schedule::triggers_runtime::task_check_state_file_name(task_id));
        drop(std::fs::remove_file(file));
        drop(self.key_store.delete_key(&crate::scheduled::link_secret_key(task_id)));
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
        let folder = self.execution.deps.task_workspace_folder(task)?;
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
}

/// A run `run_event` refused because the task is gone, paused, off or has no trigger (TS
/// `ScheduledTaskIneligible`): the event is dropped, never retried.
const INELIGIBLE_TRIGGER_ERROR: &str = "ineligible:";

/// The watch timer (TS `triggers.start()` / `rearm`): each enabled watch or connected-app task is
/// checked at its persisted next-check time (right away for a new one) and then every
/// `everyMinutes`; a change runs the task through [`DesktopTriggerDeps::run_event`], at most four
/// trigger runs at once (`MAX_CONCURRENT_TRIGGER_RUNS`). Nothing is checked while scheduled tasks
/// are off; quitting stops the triggers ([`ScheduleRuntime::stop`]).
async fn drive_watches(
    triggers: Arc<aiden_schedule::triggers_runtime::ScheduledTaskTriggers>,
    deps: Arc<DesktopTriggerDeps>,
    rearm: Arc<Notify>,
) {
    use aiden_schedule::trigger::ScheduledTaskTrigger;
    let in_flight: Arc<Mutex<HashSet<String>>> = Arc::default();
    // Task id → (the trigger it was armed for, when it is next checked). Seeded from the persisted
    // book once per task and trigger change, so an ordinary tick never rewrites the file.
    let mut armed: HashMap<String, (String, u64)> = HashMap::new();
    // `startScheduledTaskTriggers`: replay accepted events and arm held ones.
    triggers.start().await;
    loop {
        tokio::select! {
            () = tokio::time::sleep(TIMER_TICK) => {}
            () = rearm.notified() => { armed.clear(); }
        }
        if !deps.core.is_globally_enabled().await || !deps.core.is_active().await {
            armed.clear();
            continue;
        }
        let now = u64::try_from(deps.clock.now_ms()).unwrap_or(0);
        let mut seen = HashSet::new();
        for task in deps.store.list().await {
            let (every_minutes, key) = match &task.trigger {
                Some(
                    ScheduledTaskTrigger::Watch { every_minutes, .. }
                    | ScheduledTaskTrigger::Connector { every_minutes, .. },
                ) => (u64::from(*every_minutes), serde_json::to_string(&task.trigger).unwrap_or_default()),
                _ => continue,
            };
            if !task.enabled || task.bot_id.is_some() {
                continue;
            }
            seen.insert(task.id.clone());
            let entry = armed.entry(task.id.clone()).or_insert_with(|| (key.clone(), u64::MAX));
            if entry.0 != key {
                *entry = (key, u64::MAX);
            }
            if entry.1 == u64::MAX {
                // A new task or a changed trigger: seed the due time from the persisted book.
                entry.1 = triggers
                    .routine(&task.id)
                    .await
                    .and_then(|routine| routine.watch.and_then(|watch| watch.next_check_at))
                    .unwrap_or(now);
            }
            if entry.1 > now || !lock(&in_flight).insert(task.id.clone()) {
                continue;
            }
            entry.1 = now + every_minutes.max(1) * 60_000;
            let (triggers, in_flight, id) = (Arc::clone(&triggers), Arc::clone(&in_flight), task.id.clone());
            tokio::spawn(async move {
                let _outcome = triggers.check_now(&id).await;
                lock(&in_flight).remove(&id);
            });
        }
        armed.retain(|id, _| seen.contains(id));
    }
}

/// The persisted trigger book's task half (`scheduled-task-triggers-main.ts`'s `triggerStore`).
struct DesktopBookTasks {
    store: Arc<ScheduleStore>,
    ui: UiSender,
    state_dir: PathBuf,
    key_store: Arc<aiden_secrets::provider_keys::ProviderKeyStore>,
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
        let file = self.state_dir.join(aiden_schedule::triggers_runtime::task_check_state_file_name(task_id));
        drop(std::fs::remove_file(file));
        drop(self.key_store.delete_key(&crate::scheduled::link_secret_key(task_id)));
    }
}

/// The desktop ports behind Find sources and a connected-app check
/// (`scheduled-task-connector-main.ts`): connections that are already open only.
struct DesktopConnectorPorts {
    mcp: Arc<aiden_chat_orchestration::mcp::McpManager>,
    clock: Arc<dyn Clock>,
}

impl DesktopConnectorPorts {
    fn details(&self) -> Vec<ToolMcpServerDetails> {
        mcp_details_for(&self.mcp)
    }

    fn call(&self, server_id: &str, tool: &str, arguments: Option<Value>) -> Result<Value, String> {
        let result = self
            .mcp
            .call_existing_tool(server_id, tool, arguments.map(JsonValue::from))
            .map_err(|error| error.to_string())?;
        let value = serde_json::to_value(&result).map_err(|error| error.to_string())?;
        connector_value(&value).ok_or_else(|| "The connector returned an unexpected result.".to_owned())
    }

    /// The mailboxes this open iMCP connection lists: `(mailbox, account)` pairs.
    fn mailboxes(&self, server_id: &str) -> Result<Vec<(String, String)>, String> {
        let value = self.call(server_id, "mail_mailboxes_list", None)?;
        let rows = value
            .get("itemListElement")
            .and_then(Value::as_array)
            .ok_or_else(|| "The connector returned an unexpected result.".to_owned())?;
        let mut out = Vec::new();
        for row in rows {
            let Some(mailbox) = row.get("@id").and_then(Value::as_str) else { continue };
            let Some(account) = row.get("account").and_then(|account| account.get("@id")).and_then(Value::as_str)
            else {
                continue;
            };
            out.push((mailbox.to_owned(), account.to_owned()));
        }
        Ok(out)
    }

    fn binding(
        &self,
        server: &ToolMcpServerDetails,
        mailbox: &str,
        account: &str,
    ) -> aiden_schedule::connector_trigger::ConnectorWatchBinding {
        use aiden_schedule::connector_trigger::{
            ConnectorWatchBinding, ConnectorWatchConnection, ConnectorWatchToolAuthority,
        };
        let fingerprint = aiden_schedule::tool::scheduled_mcp_server_binding_for(server).fingerprint;
        // TS `ImcpMailWatchBinding`: exactly the two verified read tools.
        let names: Vec<String> = vec!["mail_mailboxes_list".to_owned(), "mail_messages_search".to_owned()];
        let tool = |name: &str| ConnectorWatchToolAuthority {
            name: name.to_owned(),
            tool_id: name.to_owned(),
            effect: "read".to_owned(),
            input_schema_fingerprint: sha256_text(&format!("{name}:in")),
            output_schema_fingerprint: "no-schema".to_owned(),
            effect_fingerprint: "read".to_owned(),
            exact_fingerprint: sha256_text(&format!("{name}:exact")),
        };
        let tools: Vec<ConnectorWatchToolAuthority> = names.iter().map(|name| tool(name)).collect();
        let toolset = sha256_text(&names.join("\n"));
        ConnectorWatchBinding {
            adapter: "imcp-mail-v1".to_owned(),
            server_id: server.server.id.clone(),
            mailbox: Some(mailbox.to_owned()),
            account: Some(account.to_owned()),
            account_id: None,
            calendar_id: None,
            connection: ConnectorWatchConnection {
                source_id: server.server.id.clone(),
                connection_fingerprint: sha256_text(&format!("{fingerprint}:connection")),
                toolset_fingerprint: toolset.clone(),
                exact_fingerprint: sha256_text(&format!("{fingerprint}:{toolset}")),
                tools: tools.clone(),
            },
            tools,
            labels: aiden_schedule::trigger::ScheduledTaskConnectorSourceLabels {
                provider_label: server.server.name.clone(),
                account_label: "Selected Mail account".to_owned(),
                resource_label: mailbox.to_owned(),
            },
            contract: None,
        }
    }
}

#[async_trait]
impl aiden_schedule::connector_trigger::TaskConnectorPorts for DesktopConnectorPorts {
    async fn discover(&self) -> aiden_schedule::connector_trigger::ConnectorDiscovery {
        use aiden_schedule::connector_trigger::ConnectorDiscovery;
        let mut bindings = Vec::new();
        let mut unavailable_reasons = Vec::new();
        let servers = self.details();
        let mail: Vec<&ToolMcpServerDetails> = servers
            .iter()
            .filter(|server| server.server.enabled && server.offers_tools())
            .filter(|server| server.authority.preset_id.as_deref() == Some("imcp"))
            // TS `process.platform === "darwin"`: Mail sources are a Mac's own.
            .filter(|_| cfg!(target_os = "macos"))
            .collect();
        let composio: Vec<&ToolMcpServerDetails> = servers
            .iter()
            .filter(|server| server.server.enabled && server.offers_tools())
            .filter(|server| server.authority.preset_id.as_deref() == Some("composio"))
            .collect();
        for server in &mail {
            match self.mailboxes(&server.server.id) {
                Ok(mailboxes) => {
                    for (mailbox, account) in mailboxes {
                        bindings.push(self.binding(server, &mailbox, &account));
                    }
                }
                // Not the connector layer's own message (no open connection, or a transport error).
                Err(_) => unavailable_reasons
                    .push("Mail sources are unavailable. Finish existing access in Settings → Connectors.".to_owned()),
            }
        }
        // TS `calendar.available()` is false until the Bot connector-watch transport is installed
        // (`installElectronConnectorWatchTransport`, Bots startup only: plan §10 v0.5).
        if !composio.is_empty() {
            unavailable_reasons.push("Calendar sources aren't available on this computer yet.".to_owned());
        }
        if mail.is_empty() && composio.is_empty() {
            unavailable_reasons.push(
                if cfg!(target_os = "macos") {
                    "Connect iMCP or Composio in Settings → Connectors first."
                } else {
                    "Connect Composio in Settings → Connectors first."
                }
                .to_owned(),
            );
        }
        ConnectorDiscovery { bindings, unavailable_reasons }
    }

    async fn read(
        &self,
        _task_id: &str,
        binding: &aiden_schedule::connector_trigger::ConnectorWatchBinding,
        condition: &aiden_schedule::trigger::ConnectorWatchCondition,
        baseline: Option<&aiden_schedule::connector_trigger::ConnectorWatchBaseline>,
    ) -> Result<
        aiden_schedule::connector_trigger::ConnectorRead,
        aiden_schedule::connector_trigger::BotConnectorWatchError,
    > {
        use aiden_schedule::connector_trigger::{
            BotConnectorWatchError, ConnectorRead, ConnectorWatchItem, compare_imcp_watch,
        };
        use aiden_schedule::trigger::ConnectorWatchCondition;
        let fail = |message: &str| BotConnectorWatchError(message.to_owned());
        if binding.adapter != "imcp-mail-v1" {
            return Err(fail("Calendar checks aren't available on this computer yet."));
        }
        let ConnectorWatchCondition::Email { unread_only, sender, subject } = condition else {
            return Err(fail("This task's source doesn't match what it watches."));
        };
        if !cfg!(target_os = "macos") {
            return Err(fail("Mail checks run on a Mac only."));
        }
        let mailboxes = self
            .mailboxes(&binding.server_id)
            .map_err(|_| fail("The connected app couldn't be read. Check it in Settings → Connectors."))?;
        if !mailboxes.iter().any(|(mailbox, account)| {
            Some(mailbox) == binding.mailbox.as_ref() && Some(account) == binding.account.as_ref()
        }) {
            return Err(fail("This mailbox or account changed. Choose it again."));
        }
        let mut items: Vec<ConnectorWatchItem> = Vec::new();
        let mut identities = HashSet::new();
        let mut cursor: Option<String> = None;
        let mut cursors = HashSet::new();
        for _ in 0..5 {
            let mut arguments = json!({
                "mailbox": binding.mailbox.clone().unwrap_or_default(),
                "limit": 50,
            });
            if *unread_only {
                arguments["isRead"] = json!(false);
            }
            if let Some(sender) = sender {
                arguments["sender"] = json!(sender);
            }
            if let Some(subject) = subject {
                arguments["subject"] = json!(subject);
            }
            if let Some(cursor) = &cursor {
                arguments["cursor"] = json!(cursor);
            }
            let value = self
                .call(&binding.server_id, "mail_messages_search", Some(arguments))
                .map_err(|_| fail("The connected app couldn't be read. Check it in Settings → Connectors."))?;
            let rows = value
                .get("itemListElement")
                .and_then(Value::as_array)
                .ok_or_else(|| fail("The connector returned an unexpected result."))?;
            for row in rows {
                let Some(id) = row.get("@id").and_then(Value::as_str) else {
                    return Err(fail("The connector returned an invalid item."));
                };
                if row.get("mailbox").and_then(Value::as_str) != binding.mailbox.as_deref()
                    || row.get("isRead").and_then(Value::as_bool).is_none()
                {
                    return Err(fail("Mail returned a different mailbox or an invalid item."));
                }
                if !identities.insert(id.to_owned()) {
                    return Err(fail("Mail repeated a message across pages."));
                }
                let subject = row.get("subject").and_then(Value::as_str);
                let sender = row.get("sender").and_then(|sender| sender.get("email")).and_then(Value::as_str);
                let received = row.get("dateReceived").and_then(Value::as_str).unwrap_or_default();
                let read = row.get("isRead").and_then(Value::as_bool).unwrap_or(false);
                items.push(ConnectorWatchItem {
                    id: id.to_owned(),
                    title: subject.filter(|subject| !subject.is_empty()).unwrap_or("(No subject)").to_owned(),
                    signature: serde_json::to_string(&(subject, sender, received, read)).unwrap_or_default(),
                    starts_at: None,
                    cancelled: None,
                });
            }
            match value.get("nextCursor") {
                None | Some(Value::Null) => {
                    let now = i64::try_from(self.now_ms()).unwrap_or(0);
                    let (baseline, changes) = compare_imcp_watch("email", baseline, &items, now)?;
                    return Ok(ConnectorRead { items, baseline, changes });
                }
                Some(Value::String(next)) => {
                    if rows.is_empty() || !cursors.insert(next.clone()) {
                        return Err(fail("Mail repeated a cursor or returned an incomplete page."));
                    }
                    cursor = Some(next.clone());
                }
                Some(_) => return Err(fail("The connector returned an unexpected result.")),
            }
        }
        Err(fail("The mail result has more pages than this watch can safely read. Narrow its filter."))
    }

    async fn server(&self, server_id: &str) -> Option<ToolMcpServerDetails> {
        self.details().into_iter().find(|server| server.server.id == server_id)
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.clock.now_ms()).unwrap_or(0)
    }
}

/// `connectorWatchJson`: the bounded JSON behind one MCP result (structured content, or one text part).
fn connector_value(result: &Value) -> Option<Value> {
    let object = result.as_object()?;
    if let Some(structured) = object.get("structuredContent") {
        return Some(structured.clone());
    }
    let text = object.get("content")?.as_array()?.first()?.get("text")?.as_str()?;
    serde_json::from_str(text).ok()
}

fn sha256_text(text: &str) -> String {
    aiden_fs::sha256::sha256_hex(text.as_bytes())
}

/// The timer (TS one `Cron` job per task plus `createCatchUpQueue`). The core arms one job per
/// enabled task when it starts, saves, resumes or is switched back on; each tick fires the jobs
/// whose time has come and starts the missed fires the catch-up queue admits (at most
/// `CATCH_UP_CONCURRENCY` at once, `CATCH_UP_STAGGER_MS` apart). A wall-clock check, so a fire
/// that came due while the computer slept runs as soon as it wakes.
async fn drive_timers(core: Arc<ScheduleServiceCore>, clock: Arc<dyn Clock>, rearm: Arc<Notify>) {
    loop {
        let now = clock.now_ms();
        core.pump_catch_up(now);
        core.fire_due_jobs(now);
        tokio::select! {
            () = tokio::time::sleep(TIMER_TICK) => {}
            () = rearm.notified() => {}
        }
    }
}

/// Re-reads the task list into the Scheduled view and Settings → Scheduled tasks.
pub(crate) fn refresh_tasks(app: &mut App) {
    let store = Arc::clone(&app.scheduled.schedule_store);
    let tasks = app.scheduled.run_async(store.list());
    app.scheduled.view_state.tasks = tasks.clone();
    app.scheduled.settings_state.tasks = tasks;
}

/// The kill switch (`setGlobalEnabled`): off cancels every run and disarms the timers; on re-arms
/// them from now (a fire missed while off is not caught up, as TS `rescheduleAll`).
pub(crate) fn set_globally_enabled(app: &mut App, enabled: bool) {
    let Some(scheduler) = app.scheduled.runtime.scheduler.clone() else { return };
    let core = Arc::clone(&scheduler.core);
    let switched = block_on(&scheduler.handle, async move { core.set_global_enabled(enabled).await });
    if let Err(error) = switched {
        eprintln!("schedule: could not switch scheduled tasks {}: {error}", if enabled { "on" } else { "off" });
    }
    // The timer looks at the re-armed jobs now rather than on its next tick.
    scheduler.rearm.notify_one();
    refresh_tasks(app);
}

/// Saves, pauses, resumes or removes through the service so the timer follows the change.
pub(crate) fn with_core<T>(
    app: &mut App,
    op: impl FnOnce(Arc<ScheduleServiceCore>) -> std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send>>,
) -> Option<T> {
    let scheduler = app.scheduled.runtime.scheduler.clone()?;
    let fut = op(Arc::clone(&scheduler.core));
    Some(block_on(&scheduler.handle, fut))
}

/// `UiEvent::App(AppEvent::Scheduled(..))` on the UI thread.
pub(crate) fn apply_ui_event(app: &mut App, event: ScheduleUiEvent) {
    match event {
        ScheduleUiEvent::ChatInfo { chat_id, reply } => {
            drop(reply.send(chat_info(app, &chat_id)));
        }
        ScheduleUiEvent::EnsureChat { chat_id, task, reply } => {
            drop(reply.send(ensure_chat(app, &chat_id, &task)));
        }
        ScheduleUiEvent::Append { chat_id, role, content, notice, reply } => {
            drop(reply.send(append(app, &chat_id, role, &content, notice)));
        }
        ScheduleUiEvent::StartTurn { task, chat_id, text, notice, policy, reply, finished } => {
            let result = start_turn(app, &task, &chat_id, &text, notice, *policy, finished);
            drop(reply.send(result));
        }
        ScheduleUiEvent::IsIdle { chat_id, reply } => {
            let busy = app.turns.live.contains_key(&chat_id)
                || app.services.background.as_ref().is_some_and(|b| b.service.is_busy(&chat_id))
                || app.services.admission.is_admitted(&chat_id);
            let _closed = reply.send(!busy);
        }
        ScheduleUiEvent::Cancel { task_id } => {
            let chats: Vec<String> = app
                .scheduled
                .runtime
                .pending
                .iter()
                .filter(|(_, p)| p.task_id == task_id)
                .map(|(chat, _)| chat.clone())
                .collect();
            for chat_id in chats {
                app.cancel_chat_turn(&chat_id);
            }
        }
        ScheduleUiEvent::Finished { .. } => {
            refresh_tasks(app);
            app.reload_chats();
            app.sync();
        }
        ScheduleUiEvent::Changed => {
            refresh_tasks(app);
            // NOTE D-remote-d: `schedule:updated` also re-reads the settings the page shows (a
            // phone's keep-awake or settings change lands here).
            crate::hosts::scheduled::load_scheduled_settings(app);
            crate::hosts::scheduled::refresh_selected_link_state(app);
            crate::keep_awake::refresh_view(app);
            app.sync();
        }
        ScheduleUiEvent::Notify { task, body, chat_id } => {
            show_run_notification(app, &task, &body, chat_id.as_deref());
        }
        ScheduleUiEvent::RunNowFailed { message } => {
            app.toast_error_now(&message, None);
        }
    }
}

fn chat_info(app: &App, chat_id: &str) -> Option<TaskRunChat> {
    let meta = app.services.chats.get_meta(chat_id).ok().flatten()?;
    let text = |key: &str| meta.get(key).and_then(JsonValue::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    Some(TaskRunChat {
        id: chat_id.to_owned(),
        workspace_id: text("workspaceId"),
        bot_id: text("botId"),
        has_owner: meta.get("owner").is_some_and(|owner| !matches!(owner, JsonValue::Null)),
    })
}

/// TS `ensureChat`'s `chatStore.create`: the task's own chat, titled after the task, on its model.
/// A durable create whose index repair stays indeterminate keeps its exact minted identity
/// (`ChatCreateReconciliationRequiredError`), so a later run never makes a second chat.
fn ensure_chat(
    app: &mut App,
    chat_id: &str,
    task: &ScheduledTask,
) -> Result<String, aiden_schedule::ScheduledChatCreateError> {
    use aiden_schedule::ScheduledChatCreateError;
    if app.services.chats.get_meta(chat_id).ok().flatten().is_some() {
        return Ok(chat_id.to_owned());
    }
    let chats_dir = app.paths.user_data.join("chats");
    aiden_fs::ensure_private_directory(&chats_dir, aiden_fs::Existing::Harden, &app.paths.home, &app.paths.user_data)
        .map_err(|e| ScheduledChatCreateError::Other(e.to_string()))?;
    app.services
        .chats
        .create(aiden_chats::NewChat {
            id: Some(chat_id.to_owned()),
            title: Some(task.name.clone()),
            workspace_id: task.workspace_id.clone(),
            provider_id: task.provider_id.clone(),
            model: task.model.clone(),
            ..aiden_chats::NewChat::default()
        })
        .map_err(|error| match &error {
            aiden_chats::ChatStoreError::ReconciliationRequired { chat_id } => {
                ScheduledChatCreateError::ReconciliationRequired {
                    chat_id: chat_id.clone(),
                    message: error.to_string(),
                }
            }
            other => ScheduledChatCreateError::Other(other.to_string()),
        })?;
    app.reload_chats();
    Ok(chat_id.to_owned())
}

fn append(app: &mut App, chat_id: &str, role: &str, content: &str, notice: Option<Value>) -> Result<(), String> {
    let mut message = aiden_json::Object::new();
    message.insert("role", role.into());
    message.insert("content", content.into());
    if let Some(notice) = notice.and_then(|n| aiden_json::parse(&n.to_string()).ok()) {
        message.insert("notice", notice);
    }
    app.services
        .chats
        .append_message(chat_id, &JsonValue::Object(message), aiden_chats::AppendMeta::default())
        .map_err(|e| e.to_string())?;
    if app.transcript.chat_id == chat_id {
        app.reload_transcript();
    }
    app.reload_chats();
    app.sync();
    Ok(())
}

/// The model the next turn in `chat_id` runs on, when a scheduled task pinned one.
pub(crate) fn take_model_override(app: &mut App, chat_id: &str) -> Option<aiden_feature_models::ModelSelection> {
    match app.scheduled.runtime.model_override.take() {
        Some((id, selection)) if id == chat_id => Some(selection),
        other => {
            app.scheduled.runtime.model_override = other;
            None
        }
    }
}

const BUSY_REFUSALS: &[&str] = &[
    "A reply is already running in this chat.",
    "Wait for the previous response to finish saving before sending again.",
];

/// TS `prepareLlm` + `beginSurfaceGeneration`: the task's model turn in `chat_id`, with the
/// task's tool policy for as long as the turn runs.
fn start_turn(
    app: &mut App,
    task: &ScheduledTask,
    chat_id: &str,
    text: &str,
    notice: Option<Value>,
    policy: ScheduledGenerationToolPolicy,
    finished: oneshot::Sender<TurnFinish>,
) -> Result<bool, String> {
    if task.prompt.as_deref().is_none_or(|p| p.trim().is_empty()) {
        return Err("The scheduled task prompt is empty.".to_owned());
    }
    policy.assert_scopes()?;
    // `assertScheduledGenerationProvider`: an Assistant automation never runs on a provider whose
    // connection changed after the person approved it.
    if policy.mode.is_some() {
        let id = task.provider_id.as_deref().unwrap_or_default();
        let provider = crate::providers::load_providers(&app.services.stores, &|_| false)?
            .into_iter()
            .find(|provider| provider.id == id)
            .ok_or_else(|| "The scheduled task's provider is no longer available.".to_owned())?;
        aiden_schedule::assert_scheduled_generation_provider(
            policy.mode,
            &aiden_schedule::ProviderBindingInput {
                id: &provider.id,
                kind: &provider.kind,
                label: &provider.label,
                base_url: &provider.base_url,
                needs_key: provider.needs_key,
                deployment: provider.deployment.as_deref(),
                is_builtin: provider.is_builtin.unwrap_or(false),
            },
            policy.provider_fingerprint.as_deref(),
        )?;
    }
    // NOTE S-final2: `assertScheduledMcpServerBindings(servers, ctx.mcpServerBindings)`: a run
    // whose approved MCP servers changed since the task was confirmed fails before it starts.
    if policy.allow_mcp_tools
        && let Some(bindings) = task.mcp_server_bindings.as_ref()
        && let Some(scheduler) = app.scheduled.runtime.scheduler.clone()
    {
        let details = mcp_server_details(&scheduler);
        // Matched in binding order; a bound server that is gone or switched off is left out, so the
        // count no longer matches and the check fails.
        let servers: Vec<ToolMcpServerDetails> = bindings
            .iter()
            .filter_map(|binding| details.iter().find(|d| d.server.id == binding.id && d.server.enabled).cloned())
            .collect();
        aiden_schedule::tool::assert_scheduled_mcp_server_bindings_for(&servers, bindings)?;
    }
    if let (Some(provider_id), Some(model)) = (task.provider_id.clone(), task.model.clone()) {
        app.scheduled.runtime.model_override = Some((
            chat_id.to_owned(),
            aiden_feature_models::ModelSelection { provider_id, model, thinking_level: None },
        ));
    }
    lock(&TURN_POLICIES).insert(chat_id.to_owned(), policy);
    let started = match notice.and_then(|n| aiden_json::parse(&n.to_string()).ok()) {
        Some(notice) => app.start_turn_with_notice(chat_id, text, notice),
        None => {
            let started = app.start_turn_with(chat_id, text, Vec::new());
            if started.is_ok() && app.transcript.chat_id == chat_id {
                app.reload_transcript();
            }
            started
        }
    };
    app.scheduled.runtime.model_override = None;
    let stream_id = app.turns.live.get(chat_id).and_then(|live| live.stream_id.clone());
    match (started, stream_id) {
        (Ok(()), Some(stream_id)) => {
            app.scheduled
                .runtime
                .pending
                .insert(chat_id.to_owned(), PendingTurn { task_id: task.id.clone(), stream_id, finished });
            app.sync();
            Ok(true)
        }
        (Ok(()), None) => {
            lock(&TURN_POLICIES).remove(chat_id);
            Err(app
                .turns
                .turn_errors
                .get(chat_id)
                .cloned()
                .unwrap_or_else(|| "The scheduled generation was cancelled before it started.".to_owned()))
        }
        (Err(error), _) => {
            lock(&TURN_POLICIES).remove(chat_id);
            if BUSY_REFUSALS.contains(&error.as_str()) { Ok(false) } else { Err(error) }
        }
    }
}

/// A turn ended (`chat:done` / `chat:error`): a scheduled one hands its answer to its run.
pub(crate) fn turn_settled(app: &mut App, chat_id: &str, stream_id: &str, finish: TurnFinish) {
    let matches = app.scheduled.runtime.pending.get(chat_id).is_some_and(|p| p.stream_id == stream_id);
    if !matches {
        return;
    }
    if let Some(pending) = app.scheduled.runtime.pending.remove(chat_id) {
        lock(&TURN_POLICIES).remove(chat_id);
        drop(pending.finished.send(finish));
    }
}

/// Per frame: a scheduled turn that left the live map without a terminal event (its start was
/// refused after admission) settles with the chat's turn error.
pub(crate) fn poll(app: &mut App) -> bool {
    let gone: Vec<String> = app
        .scheduled
        .runtime
        .pending
        .iter()
        .filter(|(chat, pending)| {
            app.turns.live.get(*chat).and_then(|live| live.stream_id.as_deref()) != Some(pending.stream_id.as_str())
        })
        .map(|(chat, _)| chat.clone())
        .collect();
    for chat_id in &gone {
        if let Some(pending) = app.scheduled.runtime.pending.remove(chat_id) {
            lock(&TURN_POLICIES).remove(chat_id);
            let error = app
                .turns
                .turn_errors
                .get(chat_id)
                .cloned()
                .unwrap_or_else(|| "The scheduled generation ended before it finished.".to_owned());
            drop(pending.finished.send(TurnFinish { content: String::new(), error: Some(error), cancelled: false }));
        }
    }
    !gone.is_empty()
}

/// TS `notify(task, body, chatId)`: `showScheduledNotification` with the delivery warning
/// `schedule-execution.ts` logs (`logger.warn("schedule", "Scheduled notification ... failed.")`).
fn show_run_notification(app: &mut App, task: &ScheduledTask, body: &str, chat_id: Option<&str>) {
    let deps = NotificationDeps { system: app.env.redirect.is_none(), shown: Vec::new().into() };
    aiden_schedule::notify_scheduled_run(task, body, chat_id, &deps, &|message: &str| {
        eprintln!("schedule: {message}");
    });
    app.scheduled.runtime.notifications.extend(deps.shown.into_inner());
}

struct NotificationDeps {
    /// Post a system notification (off in tests, which use loopback fakes only).
    system: bool,
    shown: std::cell::RefCell<Vec<(String, String)>>,
}

struct NotificationHandle {
    title: String,
    body: String,
    system: bool,
}

impl aiden_schedule::ScheduledNotificationHandle for NotificationHandle {
    fn on_click(&mut self, _listener: Box<dyn Fn() + Send + Sync>) -> Result<(), String> {
        Ok(())
    }

    fn show(&mut self) -> Result<(), String> {
        if self.system {
            use aiden_remote_host::pairing_requests::{
                PairingRequestNotificationContent, PairingRequestNotifierSystem,
            };
            let system = crate::notifications::SystemNotifications::new();
            if system.is_supported() {
                let content = PairingRequestNotificationContent { title: self.title.clone(), body: self.body.clone() };
                system.notify(&content, Arc::new(|| {})).map_err(|()| "notification failed".to_owned())?;
            }
        }
        Ok(())
    }
}

impl aiden_schedule::ScheduledNotificationDependencies for NotificationDeps {
    fn is_supported(&self) -> Result<bool, String> {
        Ok(true)
    }

    fn create(&self, title: &str, body: &str) -> Result<Box<dyn aiden_schedule::ScheduledNotificationHandle>, String> {
        self.shown.borrow_mut().push((title.to_owned(), body.to_owned()));
        Ok(Box::new(NotificationHandle { title: title.to_owned(), body: body.to_owned(), system: self.system }))
    }

    fn open_chat(&self, _chat_id: &str) -> Result<(), String> {
        Ok(())
    }
}

// ── Service events ───────────────────────────────────────────────────────────────────────────

struct DesktopScheduleEvents {
    ui: UiSender,
}

impl ScheduleServiceEvents for DesktopScheduleEvents {
    fn broadcast(&self, _payload: Value) {
        send(&self.ui, ScheduleUiEvent::Changed);
    }

    fn error(&self, message: &str) {
        eprintln!("schedule: {message}");
    }

    fn error_with(&self, message: &str, cause: &str) {
        eprintln!("schedule: {message} {cause}");
    }
}

// ── Execution (`schedule-execution.ts` `run`) ────────────────────────────────────────────────

struct DesktopScheduleExecution {
    ui: UiSender,
    /// NOTE DS-sched: TS `createScheduleExecution` — one run per task at a time, the record, the
    /// `scheduled_task_ran` count, the notification and the `schedule:updated` broadcast.
    execution: aiden_schedule::ScheduledTaskExecution,
    deps: Arc<DeliveryDeps>,
}

impl DesktopScheduleExecution {
    fn new(
        ui: UiSender,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn aiden_core::IdSource>,
        delivery: TaskRunChatDelivery,
        deps: Arc<DeliveryDeps>,
    ) -> Self {
        let port = Arc::new(DesktopRunDelivery { delivery });
        let sink = Arc::new(DesktopExecutionSink {
            ui: ui.clone(),
            clock: Arc::clone(&clock),
            store: Arc::clone(&deps.store),
            analytics: Arc::clone(&deps.analytics),
        });
        let ids_for_run = Arc::clone(&ids);
        let execution = aiden_schedule::ScheduledTaskExecution::new(port, sink, Arc::new(move || ids_for_run.uuid()));
        Self { ui, execution, deps }
    }

    fn cancel_all(&self) {
        self.execution.cancel_all();
        let senders: Vec<(String, watch::Sender<bool>)> =
            lock(&self.deps.cancels).iter().map(|(id, tx)| (id.clone(), tx.clone())).collect();
        for (id, cancel) in senders {
            cancel.send(true).ok();
            send(&self.ui, ScheduleUiEvent::Cancel { task_id: id });
        }
    }

    fn cancel_task(&self, task_id: &str) -> bool {
        let stopped = self.execution.cancel(task_id);
        let Some(cancel) = lock(&self.deps.cancels).get(task_id).cloned() else {
            // The turn's own cancellation channel is gone: the run already finished.
            return stopped;
        };
        cancel.send(true).ok();
        send(&self.ui, ScheduleUiEvent::Cancel { task_id: task_id.to_owned() });
        true
    }
}

#[async_trait]
impl ScheduleExecutionPort for DesktopScheduleExecution {
    /// TS `execution.run(task, runId, trigger)`. A refused run rejects (the core's Cron `catch`
    /// records it on the task, a manual run surfaces it); the execution records every run it starts.
    async fn run(
        &self,
        task: ScheduledTask,
        run_id: Option<String>,
        trigger: CoreRunTrigger,
    ) -> Result<ScheduledRun, String> {
        use aiden_schedule::chat_delivery::ScheduledRunTrigger as DeliveryTrigger;
        let (trigger, event_text) = match trigger {
            CoreRunTrigger::Automatic { fire_time } => (DeliveryTrigger::Automatic { fire_time }, None),
            CoreRunTrigger::Manual { key } => (DeliveryTrigger::Manual { key }, None),
            CoreRunTrigger::Event { payload, .. } => (DeliveryTrigger::Trigger { event_summary: None }, Some(payload)),
        };
        self.run_with(task, run_id, Some(trigger), event_text).await
    }

    fn cancel(&self, task_id: &str) -> bool {
        self.cancel_task(task_id)
    }

    fn cancel_all(&self) {
        DesktopScheduleExecution::cancel_all(self);
    }

    fn runs_bot_routines(&self) -> bool {
        self.execution.has_bot_routine_host()
    }
}

impl DesktopScheduleExecution {
    /// TS `execution.run(task, runId, trigger)`; `event_text` is what a watch saw change
    /// (`scheduleService.runEvent`), shown with the task's prompt.
    ///
    /// NOTE DS-sched: the run itself is the library's `ScheduledTaskExecution` (TS
    /// `createScheduleExecution`): it owns the per-task controller, records the run, counts it,
    /// notifies and broadcasts. The turn's cancellation channel stays wired here, so stopping a
    /// run from the task list also stops its live turn.
    async fn run_with(
        &self,
        task: ScheduledTask,
        run_id: Option<String>,
        trigger: Option<aiden_schedule::chat_delivery::ScheduledRunTrigger>,
        event_text: Option<String>,
    ) -> Result<ScheduledRun, String> {
        let (cancel_tx, _cancel_rx) = watch::channel(false);
        let task_id = task.id.clone();
        lock(&self.deps.cancels).insert(task_id.clone(), cancel_tx);
        let options = aiden_schedule::ScheduledExecutionOptions { run_id, trigger, event_text };
        let outcome = self.execution.run(task.clone(), options).await;
        match &outcome {
            // The run's chat reloads and the views re-read once the record is in, after the
            // execution's own `schedule:updated` refresh.
            Ok(run) => {
                let _ = send(&self.ui, ScheduleUiEvent::Finished { task: Box::new(task), run: Box::new(run.clone()) });
            }
            Err(_) => {
                let _ = send(&self.ui, ScheduleUiEvent::Changed);
            }
        }
        drop(lock(&self.deps.cancels).remove(&task_id));
        outcome
    }
}

/// TS `createTaskRunChatDelivery` as the run's delivery port.
struct DesktopRunDelivery {
    delivery: TaskRunChatDelivery,
}

#[async_trait]
impl aiden_schedule::execution::ScheduleRunDelivery for DesktopRunDelivery {
    async fn deliver(&self, task: ScheduledTask, options: TaskRunDeliveryOptions) -> Result<TaskRunOutcome, String> {
        self.delivery.deliver_task_run_to_chat(&task, options).await
    }
}

/// TS `store.recordRun`, the `scheduled_task_ran` count, the `schedule:updated` broadcast and
/// `notify`: everything a finished run owns besides its chat work.
struct DesktopExecutionSink {
    ui: UiSender,
    clock: Arc<dyn Clock>,
    store: Arc<ScheduleStore>,
    analytics: Arc<aiden_analytics::service::AnalyticsService>,
}

#[async_trait]
impl aiden_schedule::execution::ScheduleExecutionSink for DesktopExecutionSink {
    async fn record_run(&self, run: ScheduledRun) -> Result<ScheduledRun, String> {
        // Announce the update before the run history is written, so the window re-reads the
        // claimed fire in the same frame that makes the run visible on disk.
        let _ = send(&self.ui, ScheduleUiEvent::Changed);
        self.store.record_run(run).await
    }

    fn broadcast_run(&self, task_id: &str, run: &ScheduledRun) {
        // `schedule:updated { taskId, run }`: the views refresh, then the run's chat reloads.
        let _ = task_id;
        send(
            &self.ui,
            ScheduleUiEvent::Finished { task: Box::new(ScheduledTask::default()), run: Box::new(run.clone()) },
        );
    }

    fn notify(&self, task: &ScheduledTask, body: &str, chat_id: Option<&str>) {
        send(
            &self.ui,
            ScheduleUiEvent::Notify {
                task: Box::new(task.clone()),
                body: body.to_owned(),
                chat_id: chat_id.map(str::to_owned),
            },
        );
    }

    fn warn(&self, message: &str) {
        eprintln!("schedule: {message}");
    }

    async fn settle_routine_fire(&self, task_id: &str, request_id: &str) {
        if let Err(error) = self.store.settle_routine_fire(task_id, request_id).await {
            self.warn(&format!("Could not settle a routine's fire: {error}"));
        }
    }

    fn report_scheduled_task_ran(&self, trigger: &str, result: &str) {
        let props = aiden_schedule::scheduled_task_ran_props(trigger, result);
        self.analytics.track_raw("scheduled_task_ran", Some(&props));
    }

    fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }
}

// ── Chat delivery ports (`createTaskRunChatDelivery` deps) ──────────────────────────────────

struct DeliveryDeps {
    ui: UiSender,
    store: Arc<ScheduleStore>,
    clock: Arc<dyn Clock>,
    stores: Arc<PortableConfigStores>,
    /// NOTE DS-sched: the `scheduled_task_ran` count (`schedule-execution.ts`
    /// `reportScheduledTaskRan`) reaches the real analytics service.
    analytics: Arc<aiden_analytics::service::AnalyticsService>,
    web_ready: Arc<dyn Fn() -> Result<bool, String> + Send + Sync>,
    cancels: Arc<Mutex<HashMap<String, watch::Sender<bool>>>>,
}

fn workspace_record(stores: &PortableConfigStores, id: &str) -> Option<aiden_json::Value> {
    stores
        .local
        .load()
        .ok()?
        .get("workspaces")?
        .as_array()?
        .iter()
        .find(|w| w.get("id").and_then(aiden_json::Value::as_str) == Some(id))
        .cloned()
}

impl DeliveryDeps {
    /// TS `assertTaskWorkspaceReady`: the folder a task's workspace still has.
    fn task_workspace_folder(&self, task: &ScheduledTask) -> Result<Option<PathBuf>, String> {
        let Some(id) = task.workspace_id.as_deref() else { return Ok(None) };
        let record =
            workspace_record(&self.stores, id).ok_or_else(|| "The task workspace no longer exists.".to_owned())?;
        if record.get("permission").and_then(aiden_json::Value::as_str) == Some("none") {
            return Err("The task workspace has No Access.".to_owned());
        }
        let folder = record.get("folderPath").and_then(aiden_json::Value::as_str).filter(|s| !s.is_empty());
        match folder {
            Some(folder) if !Path::new(folder).is_dir() => {
                Err("The task workspace's folder is missing. Reconnect it, then try again.".to_owned())
            }
            other => Ok(other.map(PathBuf::from)),
        }
    }

    fn cancel_for(&self, task_id: &str) -> Option<watch::Receiver<bool>> {
        lock(&self.cancels).get(task_id).map(watch::Sender::subscribe)
    }

    fn policy(&self, task: &ScheduledTask) -> ScheduledGenerationToolPolicy {
        let ready = Arc::clone(&self.web_ready);
        scheduled_generation_tool_policy(task, move || ready())
    }

    async fn run_turn(
        &self,
        task: &ScheduledTask,
        chat_id: &str,
        text: String,
        notice: Option<Value>,
    ) -> Result<Option<oneshot::Receiver<TurnFinish>>, String> {
        let (finished_tx, finished_rx) = oneshot::channel();
        let policy = Box::new(self.policy(task));
        let admitted = ask(&self.ui, |reply| ScheduleUiEvent::StartTurn {
            task: Box::new(task.clone()),
            chat_id: chat_id.to_owned(),
            text,
            notice,
            policy,
            reply,
            finished: finished_tx,
        })
        .await
        .ok_or_else(|| "The app is closing.".to_owned())??;
        Ok(admitted.then_some(finished_rx))
    }

    async fn append(
        &self,
        chat_id: &str,
        role: &'static str,
        content: String,
        notice: Option<Value>,
    ) -> Result<(), String> {
        ask(&self.ui, |reply| ScheduleUiEvent::Append { chat_id: chat_id.to_owned(), role, content, notice, reply })
            .await
            .unwrap_or_else(|| Err("The app is closing.".to_owned()))
    }
}

/// TS `finishLlm`: how the run reads the turn's end.
async fn finish_llm(
    task: &ScheduledTask,
    finished: oneshot::Receiver<TurnFinish>,
    cancel: Option<watch::Receiver<bool>>,
) -> Result<TaskRunExecution, String> {
    let terminal = finished.await.map_err(|_| "The scheduled generation is no longer active.".to_owned())?;
    if cancel.as_ref().is_some_and(|rx| *rx.borrow()) {
        return Ok(TaskRunExecution {
            result: ScheduledRunResult::Blocked,
            output: String::new(),
            error: Some("Scheduled task was cancelled.".to_owned()),
            cancelled: false,
        });
    }
    if terminal.cancelled && terminal.error.is_none() {
        return Ok(TaskRunExecution {
            result: ScheduledRunResult::Blocked,
            output: terminal.content,
            error: Some("Stopped before it finished.".to_owned()),
            cancelled: true,
        });
    }
    if let Some(error) = terminal.error {
        let lower = error.to_lowercase();
        let blocked = ["blocked", "read-only", "denied"].iter().any(|word| contains_word(&lower, word));
        return Ok(TaskRunExecution {
            result: if blocked { ScheduledRunResult::Blocked } else { ScheduledRunResult::Error },
            output: terminal.content,
            error: Some(error),
            cancelled: false,
        });
    }
    if is_silent_assistant_schedule_response(task.execution_profile.as_deref(), &terminal.content) {
        return Ok(TaskRunExecution {
            result: ScheduledRunResult::Silent,
            output: String::new(),
            error: None,
            cancelled: false,
        });
    }
    Ok(TaskRunExecution {
        result: ScheduledRunResult::Success,
        output: terminal.content,
        error: None,
        cancelled: false,
    })
}

/// `/\bword\b/iu` on already-lowercased text.
fn contains_word(text: &str, word: &str) -> bool {
    let boundary = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
    text.match_indices(word)
        .any(|(at, _)| boundary(text[..at].chars().next_back()) && boundary(text[at + word.len()..].chars().next()))
}

struct AdmittedTurn {
    task: ScheduledTask,
    finished: oneshot::Receiver<TurnFinish>,
    cancel: Option<watch::Receiver<bool>>,
}

#[async_trait]
impl AdmittedTurnHandle for AdmittedTurn {
    async fn finish(self: Box<Self>) -> Result<TaskRunExecution, String> {
        finish_llm(&self.task, self.finished, self.cancel).await
    }
}

#[async_trait]
impl TaskRunChatDeliveryDeps for DeliveryDeps {
    async fn get_chat(&self, chat_id: &str) -> Option<TaskRunChat> {
        ask(&self.ui, |reply| ScheduleUiEvent::ChatInfo { chat_id: chat_id.to_owned(), reply }).await.flatten()
    }

    async fn current_task(&self, task_id: &str) -> Option<ScheduledTask> {
        self.store.get(task_id).await
    }

    async fn release_origin_chat(&self, task_id: &str, chat_id: &str) -> Result<(), String> {
        if self.store.clear_origin_chat(task_id, Some(chat_id), None).await?.is_some() {
            send(&self.ui, ScheduleUiEvent::Changed);
        }
        Ok(())
    }

    async fn ensure_own_chat(&self, task: &ScheduledTask) -> Result<String, String> {
        // TS `createScheduledChatClaim(claimedChatId, () => chatStore.create(..))`: a create whose
        // index repair stays indeterminate keeps the minted identity instead of orphaning it.
        let create = |claimed: String| {
            let ui = self.ui.clone();
            let task = task.clone();
            async move {
                let claim_id = claimed.clone();
                aiden_schedule::create_scheduled_chat_claim(&claim_id, move || {
                    let ui = ui.clone();
                    let task = task.clone();
                    let claimed = claimed.clone();
                    async move {
                        ask(&ui, |reply| ScheduleUiEvent::EnsureChat { chat_id: claimed, task: Box::new(task), reply })
                            .await
                            .unwrap_or_else(|| {
                                Err(aiden_schedule::ScheduledChatCreateError::Other("The app is closing.".to_owned()))
                            })
                    }
                })
                .await
            }
        };
        let chat_id = self.store.ensure_chat_id(&task.id, create).await?;
        if self.get_chat(&chat_id).await.is_some() {
            return Ok(chat_id);
        }
        // The saved chat is gone: claim a new one once.
        self.store.clear_chat_id(&task.id).await?;
        let chat_id = self.store.ensure_chat_id(&task.id, create).await?;
        if self.get_chat(&chat_id).await.is_none() {
            return Err("Could not create the scheduled task's dedicated chat.".to_owned());
        }
        Ok(chat_id)
    }

    async fn run_in_own_chat(
        &self,
        task: &ScheduledTask,
        chat_id: &str,
        event_text: Option<&str>,
    ) -> Result<TaskRunExecution, String> {
        if task.mode == ScheduledTaskMode::Script {
            // TS `executeScript`: the chat says what happened.
            let execution = self.run_script(task).await?;
            let line = match execution.result {
                ScheduledRunResult::Blocked => {
                    Some(execution.error.clone().unwrap_or_else(|| "Scheduled task was cancelled.".to_owned()))
                }
                ScheduledRunResult::Error => {
                    Some(format!("Scheduled task failed: {}", execution.error.as_deref().unwrap_or("unknown error")))
                }
                ScheduledRunResult::Success => Some(execution.output.clone()),
                _ => None,
            };
            if let Some(line) = line {
                self.append(chat_id, "assistant", line, None).await?;
            }
            return Ok(execution);
        }
        // TS `executeLlm`: the prompt is a plain user message in the task's own chat.
        let prompt = std::iter::once(task.prompt.as_deref().unwrap_or("").trim())
            .chain(event_text)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let cancel = self.cancel_for(&task.id);
        if cancel.as_ref().is_some_and(|rx| *rx.borrow()) {
            return Err("Scheduled task was cancelled.".to_owned());
        }
        let finished = self
            .run_turn(task, chat_id, prompt, None)
            .await?
            .ok_or_else(|| "The scheduled task's dedicated chat already has a turn in progress.".to_owned())?;
        let execution = finish_llm(task, finished, cancel.clone()).await?;
        if cancel.as_ref().is_some_and(|rx| *rx.borrow()) {
            self.wait_for_idle(chat_id, 60_000).await;
            drop(self.append(chat_id, "assistant", "Scheduled task was cancelled.".to_owned(), None).await);
        }
        Ok(execution)
    }

    async fn report_own_chat_failure(&self, task: &ScheduledTask, chat_id: &str, message: &str) -> Result<(), String> {
        if task.mode == ScheduledTaskMode::Llm {
            self.wait_for_idle(chat_id, 60_000).await;
        }
        self.append(chat_id, "assistant", message.to_owned(), None).await
    }

    /// TS `runTaskScript`.
    async fn run_script(&self, task: &ScheduledTask) -> Result<TaskRunExecution, String> {
        if task.permission != ScheduledTaskPermission::Full {
            return Err("Script tasks require Full permission because scripts can change the system.".to_owned());
        }
        let folder = self.task_workspace_folder(task)?;
        aiden_schedule::script::assert_scheduled_script_binding(
            task.script_binding.as_ref(),
            Some(folder.as_deref()),
            task.script.as_deref(),
        )?;
        let binding = task.script_binding.as_ref();
        let cwd = folder.clone().unwrap_or_else(|| {
            binding
                .map(|b| PathBuf::from(&b.file.path))
                .and_then(|p| p.parent().map(Path::to_path_buf))
                .unwrap_or_default()
        });
        let mut options = aiden_schedule::script::BoundScriptRunOptions::new(cwd);
        options.cancel = self.cancel_for(&task.id);
        let none: Option<fn() -> std::future::Ready<()>> = None;
        let result = aiden_schedule::script::run_bound_scheduled_script(binding, options, none).await?;
        Ok(if result.aborted {
            TaskRunExecution {
                result: ScheduledRunResult::Blocked,
                output: result.stdout,
                error: Some("Scheduled task was cancelled.".to_owned()),
                cancelled: false,
            }
        } else if result.timed_out {
            TaskRunExecution {
                result: ScheduledRunResult::Error,
                output: result.stdout,
                error: Some("Script timed out after 60 seconds.".to_owned()),
                cancelled: false,
            }
        } else if result.output_limit_exceeded {
            TaskRunExecution {
                result: ScheduledRunResult::Error,
                output: result.stdout,
                error: Some("Script exceeded the 1 MB output limit.".to_owned()),
                cancelled: false,
            }
        } else if result.exit_code != Some(0) {
            let detail = if result.stderr.trim().is_empty() {
                format!("Process exited with code {}.", result.exit_code.map_or("null".to_owned(), |c| c.to_string()))
            } else {
                result.stderr.trim().to_owned()
            };
            TaskRunExecution {
                result: ScheduledRunResult::Error,
                output: result.stdout,
                error: Some(detail.chars().take(4_096).collect()),
                cancelled: false,
            }
        } else if result.stdout.trim().is_empty() {
            TaskRunExecution {
                result: ScheduledRunResult::Silent,
                output: String::new(),
                error: None,
                cancelled: false,
            }
        } else {
            TaskRunExecution {
                result: ScheduledRunResult::Success,
                output: result.stdout,
                error: None,
                cancelled: false,
            }
        })
    }

    /// TS `admitTurnInChat`: the notice is saved as the chat's user message and the answer follows.
    async fn admit_turn(
        &self,
        task: &ScheduledTask,
        chat_id: &str,
        post: &AgentNoticePost,
    ) -> Result<AdmittedTaskTurn, String> {
        let cancel = self.cancel_for(&task.id);
        if cancel.as_ref().is_some_and(|rx| *rx.borrow()) {
            return Err("Scheduled task was cancelled.".to_owned());
        }
        let notice = serde_json::to_value(&post.notice).ok();
        match self.run_turn(task, chat_id, post.text.clone(), notice).await? {
            None => Ok(AdmittedTaskTurn::Busy),
            Some(finished) => {
                Ok(AdmittedTaskTurn::Admitted(Box::new(AdmittedTurn { task: task.clone(), finished, cancel })))
            }
        }
    }

    async fn wait_for_idle(&self, chat_id: &str, timeout_ms: u64) -> bool {
        let wait = async {
            loop {
                if ask(&self.ui, |reply| ScheduleUiEvent::IsIdle { chat_id: chat_id.to_owned(), reply })
                    .await
                    .unwrap_or(false)
                {
                    return true;
                }
                tokio::time::sleep(IDLE_POLL).await;
            }
        };
        tokio::time::timeout(Duration::from_millis(timeout_ms), wait).await.unwrap_or(false)
    }

    /// `noticeDelivery.post` for a record-only notice: it joins the transcript without a turn.
    async fn post_notice(&self, post: AgentNoticePost) -> AgentNoticeOutcome {
        let notice = serde_json::to_value(&post.notice).ok();
        match self.append(&post.chat_id, "user", post.text, notice).await {
            Ok(()) => AgentNoticeOutcome::Recorded { message_id: String::new(), reason: "recorded".to_owned() },
            Err(reason) => AgentNoticeOutcome::Dropped { reason, gone: false },
        }
    }

    fn cadence(&self, task: &ScheduledTask) -> String {
        match &task.trigger {
            Some(trigger) => format_scheduled_task_trigger_label(trigger),
            None => format_scheduled_task_cadence(&task.cron, &task.timezone),
        }
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.clock.now_ms()).unwrap_or(0)
    }

    fn on_error(&self, error: &str) {
        eprintln!("schedule: A scheduled task's chat delivery step failed: {error}");
    }
}

/// `webSearchService.availability().ready`, fail-closed.
fn web_search_ready_probe(app: &App) -> Arc<dyn Fn() -> Result<bool, String> + Send + Sync> {
    let stores = Arc::clone(&app.services.stores);
    Arc::new(move || {
        let settings = stores.settings.load().map_err(|e| e.to_string())?;
        let local = stores.local.load().ok();
        Ok(crate::turns::tools::resolve_web_search_settings(Some(&settings), local.as_ref()).enabled)
    })
}

// ── `schedule_task` in desktop turns (`scheduleTaskToolsForContext`) ─────────────────────────

struct ToolDeps {
    scheduler: Arc<SchedulerHandle>,
}

#[async_trait]
impl ScheduleToolDependencies for ToolDeps {
    async fn list(&self) -> Result<Vec<ScheduledTask>, String> {
        Ok(self.scheduler.store.list().await)
    }

    async fn get(&self, id: &str) -> Result<Option<ScheduledTask>, String> {
        Ok(self.scheduler.store.get(id).await)
    }

    async fn save(&self, input: ScheduledTaskInput, expected_updated_at: Option<i64>) -> Result<ScheduledTask, String> {
        let options = ServiceMutationOptions { expected_updated_at, ..ServiceMutationOptions::default() };
        let task = self.scheduler.core.save(input, options).await?;
        send(&self.scheduler.ui, ScheduleUiEvent::Changed);
        Ok(task)
    }

    async fn pause(&self, id: &str, expected_updated_at: Option<i64>) -> Result<ScheduledTask, String> {
        let options = ServiceMutationOptions { expected_updated_at, ..ServiceMutationOptions::default() };
        self.scheduler.core.pause(id, options).await
    }

    async fn resume(&self, id: &str, expected_updated_at: Option<i64>) -> Result<ScheduledTask, String> {
        let options = ServiceMutationOptions { expected_updated_at, ..ServiceMutationOptions::default() };
        let task = self.scheduler.core.resume(id, options).await?;
        self.scheduler.core.mark_streak_start(id).await;
        Ok(task)
    }

    async fn remove(&self, id: &str, expected_updated_at: Option<i64>) -> Result<(), String> {
        let options = ServiceMutationOptions { expected_updated_at, ..ServiceMutationOptions::default() };
        self.scheduler.core.remove(id, options).await
    }

    async fn run_now(&self, id: &str, expected_updated_at: Option<i64>) -> Result<ScheduledRun, String> {
        let options = ServiceMutationOptions {
            expected_updated_at,
            run_id: Some(format!("{MANUAL_RUN_ID_PREFIX}{}", uuid_like(self.scheduler.clock.now_ms()))),
            ..ServiceMutationOptions::default()
        };
        // The run lands in its own chat (or the task's origin chat, once this turn ends); the
        // tool answers as soon as it is started, like TS `runNow` through the scheduler.
        let core = Arc::clone(&self.scheduler.core);
        let id = id.to_owned();
        let task = self.scheduler.store.get(&id).await.ok_or_else(|| "Scheduled task not found.".to_owned())?;
        drop(self.scheduler.handle.spawn(async move { drop(core.run_now(&id, options).await) }));
        Ok(ScheduledRun {
            id: String::new(),
            task_id: task.id,
            started_at: self.scheduler.store.now_ms(),
            finished_at: self.scheduler.store.now_ms(),
            result: ScheduledRunResult::Success,
            output: "Started.".to_owned(),
            error: None,
            chat_id: task.chat_id,
            cancelled: None,
            skip_reason: None,
            by_hand: None,
        })
    }

    async fn get_workspace(&self, id: &str) -> Option<ToolWorkspace> {
        let record = workspace_record(&self.scheduler.stores, id)?;
        Some(ToolWorkspace {
            id: id.to_owned(),
            name: record.get("name").and_then(aiden_json::Value::as_str).unwrap_or_default().to_owned(),
            folder_path: PathBuf::from(
                record.get("folderPath").and_then(aiden_json::Value::as_str).unwrap_or_default(),
            ),
        })
    }

    async fn list_mcp_servers(&self) -> Vec<ToolMcpServer> {
        mcp_servers(&self.scheduler)
    }

    async fn validate_script(
        &self,
        script: &str,
        workspace_root: Option<&PathBuf>,
        binding: Option<&ScheduledScriptBinding>,
    ) -> Result<ScheduledScriptBinding, String> {
        if let Some(binding) = binding {
            aiden_schedule::script::assert_scheduled_script_binding(
                Some(binding),
                Some(workspace_root.map(PathBuf::as_path)),
                Some(script),
            )?;
            return Ok(binding.clone());
        }
        aiden_schedule::script::bind_scheduled_script(&aiden_schedule::script::ScriptLookupInput {
            script: script.to_owned(),
            workspace_root: workspace_root.cloned(),
            home_directory: Some(self.scheduler.home.clone()),
        })
    }

    async fn is_scheduling_enabled(&self) -> bool {
        self.scheduler.core.is_globally_enabled().await
    }

    /// NOTE R-sched-A1: the configured servers with their connection authority (args, env,
    /// headers, OAuth) and model exposure, so an approval binds what TS binds.
    async fn list_mcp_server_details(&self) -> Vec<ToolMcpServerDetails> {
        mcp_server_details(&self.scheduler)
    }

    /// `getSettings()`: the app-default provider and model a task falls back to.
    async fn get_settings(&self) -> ToolAppSettings {
        app_default_selection(&self.scheduler.stores)
    }

    /// `selectionProvider(providerId)`: the app-default provider's label and model names.
    async fn selection_provider(&self, provider_id: &str) -> Option<ToolSelectionProvider> {
        selection_provider(&self.scheduler.stores, provider_id)
    }

    fn now_ms(&self) -> i64 {
        self.scheduler.store.now_ms()
    }
}

/// `settings.lastProviderId` / `settings.lastModel`.
fn app_default_selection(stores: &PortableConfigStores) -> ToolAppSettings {
    let doc = stores.settings.load().ok();
    let settings = doc.as_ref().and_then(|d| d.get("settings"));
    let text = |key: &str| {
        settings
            .and_then(|s| s.get(key))
            .and_then(aiden_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    ToolAppSettings { last_provider_id: text("lastProviderId"), last_model: text("lastModel") }
}

/// A selectable provider's display fields (`StoredProvider`: label, default model, model names).
fn selection_provider(stores: &PortableConfigStores, provider_id: &str) -> Option<ToolSelectionProvider> {
    let provider = crate::providers::load_providers(stores, &|_| false)
        .ok()?
        .into_iter()
        .find(|provider| provider.id == provider_id)?;
    let model_names = provider
        .model_metadata
        .iter()
        .flatten()
        .filter_map(|(model, metadata)| metadata.name.clone().map(|name| (model.clone(), name)))
        .collect();
    Some(ToolSelectionProvider {
        label: Some(provider.label).filter(|l| !l.is_empty()),
        default_model: provider.default_model,
        model_names,
    })
}

/// The chat's pinned model as the tool's `modelSelection`, with display names.
fn chat_model_selection(stores: &PortableConfigStores, provider_id: String, model: String) -> ToolModelSelection {
    let provider = selection_provider(stores, &provider_id);
    ToolModelSelection {
        provider_name: provider.as_ref().and_then(|p| p.label.clone()).unwrap_or_else(|| provider_id.clone()),
        model_name: provider.as_ref().and_then(|p| p.model_names.get(&model).cloned()).unwrap_or_else(|| model.clone()),
        provider_id,
        model,
        provider_fingerprint: None,
    }
}

fn mcp_server_details(scheduler: &SchedulerHandle) -> Vec<ToolMcpServerDetails> {
    mcp_details_for(&scheduler.mcp)
}

/// Every configured server as the schedule/connector bindings see it (`listMcpServerDetails`).
fn mcp_details_for(mcp: &aiden_chat_orchestration::mcp::McpManager) -> Vec<ToolMcpServerDetails> {
    use aiden_mcp::exposure::McpExposure;
    mcp.configured_servers()
        .into_iter()
        .map(|server| {
            let authority = ToolMcpServerAuthority {
                description: server.description.clone(),
                args: (!server.args.is_empty()).then(|| server.args.clone()),
                env: (!server.env.is_empty()).then(|| server.env.clone()),
                headers: (!server.headers.is_empty()).then(|| server.headers.clone()),
                oauth: server.oauth.then(|| json!(true)),
                auth_server_metadata_url: server.auth_server_metadata_url.clone(),
                oauth_client_id: server.oauth_client_id.clone(),
                oauth_client_secret: server.oauth_client_secret.clone(),
                auth_provider: server.auth_provider.clone(),
                preset_id: server.preset_id.clone(),
                exposure: Some(
                    match server.exposure {
                        McpExposure::Auto => "auto",
                        McpExposure::Direct => "direct",
                        McpExposure::Hidden => "hidden",
                    }
                    .to_owned(),
                ),
                hidden_tools: (!server.hidden_tools.is_empty()).then(|| server.hidden_tools.clone()),
            };
            ToolMcpServerDetails { server: tool_mcp_server(server), authority }
        })
        .collect()
}

pub(crate) fn uuid_like(now_ms: i64) -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let at = now_ms.max(0);
    format!("{at:x}-{n:x}")
}

fn tool_mcp_server(server: aiden_mcp::server::McpServer) -> ToolMcpServer {
    ToolMcpServer {
        id: server.id,
        name: server.name,
        transport: match server.transport {
            aiden_mcp::server::McpTransport::Stdio => "stdio".to_owned(),
            aiden_mcp::server::McpTransport::Http => "http".to_owned(),
        },
        url: server.url,
        command: server.command,
        enabled: server.enabled,
    }
}

fn mcp_servers(scheduler: &SchedulerHandle) -> Vec<ToolMcpServer> {
    scheduler.mcp.configured_servers().into_iter().map(tool_mcp_server).collect()
}

/// TS `SCHEDULE_TOOL_DESCRIPTION` for the standard tool.
const SCHEDULE_TOOL_DESCRIPTION: &str = "Manage Aiden scheduled tasks. Actions: create, update, list, pause, resume, remove, run_now. List tasks immediately before any existing-task action, then pass its exact id, taskName, and updatedAt revision so stale changes and runs fail closed. Create requires name and cron plus prompt for llm mode or script for script mode; an llm task can instead take a trigger (a URL or script watch, or a link) to run when something happens. Tasks default to read-only; use full only when the task clearly needs unattended writes or commands. Scheduled runs cannot call this tool.";

fn schedule_tool_parameters() -> aiden_json::Value {
    let text = |description: &str| aiden_json::json!({ "type": "string", "description": description });
    let boolean = |description: &str| aiden_json::json!({ "type": "boolean", "description": description });
    aiden_json::json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["create", "update", "list", "pause", "resume", "remove", "run_now"] },
            "id": text("Exact task ID for update, pause, resume, remove, or run_now."),
            "taskName": text("Exact task name returned by list. Required for update, pause, resume, remove, or run_now so the confirmation is understandable."),
            "expectedUpdatedAt": { "type": "number", "description": "Exact updatedAt revision returned by list. Required for update, pause, resume, remove, and run_now so stale changes fail closed." },
            "name": text("Task name. Required for create."),
            "cron": text("Five- or six-part cron expression. Required for create unless trigger is set."),
            "timezone": text("IANA timezone. Defaults to the device timezone."),
            "mode": { "type": "string", "enum": ["llm", "script"], "description": "Execution mode. Defaults to llm." },
            "prompt": text("LLM instruction. Required for llm mode."),
            "script": text("File name from the workspace or global .aiden/scripts folder."),
            "workspaceId": text("Workspace ID. Defaults to the current chat workspace on create and preserves the current workspace on update."),
            "clearWorkspace": boolean("Set true to use global scope instead of the current/default workspace. Do not combine with workspaceId."),
            "permission": { "type": "string", "enum": ["read-only", "full"], "description": "LLM task permission. Defaults to read-only." },
            "mcpServerIds": { "type": "array", "items": { "type": "string" }, "description": "Exact configured MCP server IDs approved for unattended use." },
            "notify": boolean("Show a desktop notification after non-silent runs."),
            "post_in_chat": boolean("Create only. Post each run into the chat you are in (the default when the task uses this chat's workspace); such a task can run at most every 15 minutes. Set false to run it in its own chat.")
        },
        "required": ["action"]
    })
}

/// What `scheduleTaskToolsForContext` reads for an ordinary desktop turn: the chat's workspace,
/// the chat itself as the origin a task posts into (not a Bot's, feature-owned or ephemeral chat),
/// and the chat's pinned model with its display names. `None` when the profile has no scheduler or
/// the chat is a Bot's.
struct ChatToolContext {
    scheduler: Arc<SchedulerHandle>,
    default_workspace_id: Option<String>,
    origin_chat_id: Option<String>,
    model_selection: Option<ToolModelSelection>,
}

fn chat_tool_context(
    stores: &PortableConfigStores,
    chat_id: &str,
    workspace_id: Option<&str>,
) -> Option<ChatToolContext> {
    let scheduler = scheduler_for_stores(stores)?;
    let meta = scheduler.chats.get_meta(chat_id).ok().flatten();
    let text = |key: &str| {
        meta.as_ref()
            .and_then(|m| m.get(key))
            .and_then(aiden_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    if text("botId").is_some() {
        return None;
    }
    let ordinary = meta.as_ref().is_some_and(|m| {
        m.get("owner").is_none_or(|o| matches!(o, aiden_json::Value::Null))
            && m.get("ephemeral").and_then(aiden_json::Value::as_bool) != Some(true)
    });
    let model_selection = match (text("providerId"), text("model")) {
        (Some(provider_id), Some(model)) => Some(chat_model_selection(&scheduler.stores, provider_id, model)),
        _ => None,
    };
    Some(ChatToolContext {
        default_workspace_id: workspace_id.map(str::to_owned),
        origin_chat_id: ordinary.then(|| chat_id.to_owned()),
        model_selection,
        scheduler,
    })
}

fn to_serde(value: &aiden_json::Value) -> Value {
    serde_json::from_str(&aiden_json::to_string(value)).unwrap_or(Value::Null)
}

/// `scheduleTaskToolsForContext({ workspaceId, originChatId })` for an ordinary desktop turn: the
/// standard `schedule_task` tool (the tool itself resolves `post_in_chat` and `clearWorkspace`),
/// or nothing when the profile has no scheduler or the chat is a Bot's. A scheduled turn withholds
/// it ([`apply_turn_tool_policy`]). An approved call saves exactly what its card showed: the
/// approval resolved it ([`review_schedule_tool_call`]) for the same arguments, workspace and chat.
pub(crate) fn schedule_task_tool(
    stores: &PortableConfigStores,
    _chats: &aiden_chats::ChatStore,
    chat_id: &str,
    workspace_id: Option<&str>,
) -> Option<aiden_tools::seam::ToolSpec> {
    let context = chat_tool_context(stores, chat_id, workspace_id)?;
    let run_scheduler = Arc::clone(&context.scheduler);
    let access = ScheduleToolAccess::Standard {
        default_workspace_id: context.default_workspace_id,
        origin_chat_id: context.origin_chat_id,
        model_selection: context.model_selection,
    };
    let mut spec = aiden_tools::seam::ToolSpec::new(
        SCHEDULE_TOOL_NAME,
        Arc::new(move |call, signal| {
            let args = to_serde(&call.arguments);
            let tool =
                ScheduleTaskTool::new(access.clone(), Arc::new(ToolDeps { scheduler: Arc::clone(&run_scheduler) }));
            let signal = signal.cloned();
            let cancelled = move || signal.as_ref().is_some_and(aiden_approvals::coordinator::AbortSignal::aborted);
            let result = block_on(&run_scheduler.handle, tool.execute_cancellable(&args, Some(&cancelled)));
            send(&run_scheduler.ui, ScheduleUiEvent::Changed);
            match result {
                Ok(value) => Ok(aiden_tools::seam::ToolResult::text(value.to_string())),
                Err(error) => Err(aiden_tools::seam::ToolError::new(error)),
            }
        }),
    );
    spec.label = "Scheduled Tasks".to_owned();
    spec.description = SCHEDULE_TOOL_DESCRIPTION.to_owned();
    spec.parameters = schedule_tool_parameters();
    Some(spec)
}

/// `schedule_task` through the approval gate (`prepareStandardScheduleApproval`): listing runs;
/// every other action is resolved to the exact state the scheduled-task card shows
/// (`ScheduledTaskApprovalDetails`) and that the approved call then saves. A call that can't be
/// resolved (a stale revision, a missing model, an unsafe prompt…) is refused with the reason.
pub(crate) fn review_schedule_tool_call(
    stores: &PortableConfigStores,
    chat_id: &str,
    workspace_id: Option<&str>,
    args: &aiden_json::Object,
) -> ApprovalNeed {
    let raw = to_serde(&aiden_json::Value::Object(args.clone()));
    if raw.get("action").and_then(Value::as_str) == Some("list") {
        return ApprovalNeed::Allow;
    }
    let Some(context) = chat_tool_context(stores, chat_id, workspace_id) else {
        return ApprovalNeed::Refuse("Scheduled tasks aren't available in this chat.".to_owned());
    };
    let deps = ToolDeps { scheduler: Arc::clone(&context.scheduler) };
    let prepared = block_on(
        &context.scheduler.handle,
        prepare_standard_schedule_approval_in(
            &raw,
            context.model_selection.as_ref(),
            &deps,
            context.default_workspace_id.as_deref(),
            context.origin_chat_id.as_deref(),
        ),
    );
    match prepared {
        Ok(prepared) => ApprovalNeed::Ask(Box::new(ApprovalAsk {
            summary: prepared.summary,
            details: serde_json::to_string(&prepared.details).ok().and_then(|d| aiden_json::parse(&d).ok()),
            scopes: None,
            rule_target: None,
        })),
        Err(error) => ApprovalNeed::Refuse(error),
    }
}

/// The MCP scope of `chat_id`'s live scheduled turn: `None` = not a scheduled turn;
/// `Some(None)` = no MCP; `Some(Some(scope))` = these servers (`None` scope = every server).
pub(crate) fn scheduled_mcp_scope(chat_id: &str) -> Option<Option<Option<Vec<String>>>> {
    let policy = turn_policy(chat_id)?;
    Some(policy.allow_mcp_tools.then_some(policy.mcp_server_ids))
}
