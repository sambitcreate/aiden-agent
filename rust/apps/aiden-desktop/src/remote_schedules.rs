//! Remote scheduled tasks on the desktop host (TS `aiden-remote-service-main.ts` building
//! `AidenRemoteScheduleService` over `scheduledTaskApplicationService`, and
//! `scheduled-task-application-service.ts` over the running scheduler).
//!
//! A paired phone lists, reads, creates, edits, pauses, resumes, runs and deletes this computer's
//! scheduled tasks, previews a cron, reads its scripts and MCP servers, and reads or changes the
//! scheduled-task settings and keep-awake switch, through the same [`ScheduleServiceCore`] the
//! Scheduled view and the `schedule_task` tool use. Every change refreshes the window's views.
//!
//! [`ScheduleServiceCore`]: aiden_schedule::service::ScheduleServiceCore

use std::path::PathBuf;
use std::sync::Arc;

use aiden_config::PortableConfigStores;
use aiden_json::{Object, Value as JsonValue};
use aiden_remote_host::ports::SchedulesPort;
use aiden_remote_server::catalog::RemoteModels;
use aiden_remote_server::schedules::ScheduleServicePort;
use aiden_schedule::application::{
    AppMcpServer, AppWorkspaceInfo, LifecycleSaveOptions, ScheduledTaskAppDeps, ScheduledTaskApplicationService,
};
use aiden_schedule::mcp_push::{McpPushEventDescriptor, list_mcp_push_events};
use aiden_schedule::remote_schedules::{
    AidenRemoteScheduleService, PreparedScriptSelection, RemoteKeepAwakeHost, RemoteMcpServerItem,
    RemoteScheduleAppPort, ResolvedRemoteModel, RevisionedSettings, remote_keep_awake_revision,
    remote_scheduled_settings_revision,
};
use aiden_schedule::service::{MANUAL_RUN_ID_PREFIX, ServiceMutationOptions};
use aiden_schedule::settings::{ScheduledSettingsPatch, scheduled_settings_patch};
use aiden_schedule::types::{
    ScheduledRun, ScheduledRunResult, ScheduledTask, ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission,
    ScheduledTaskSettings,
};
use async_trait::async_trait;
use serde_json::{Map, Value};

use crate::app::{AppEvent, UiEvent, UiSender};
use crate::schedule_runtime::{ScheduleUiEvent, SchedulerHandle, scheduler_for};
use crate::scheduled_ext::mcp_push_driver::McpClientPushAdapter;

const STARTING: &str = "Aiden is still starting. Try again in a moment.";

/// The desktop's `ScheduledTaskApplicationDependencies`: the profile's running scheduler (looked
/// up per call), `settings.json`, the workspace list and the MCP inventory.
struct DesktopScheduleAppDeps {
    stores: Arc<PortableConfigStores>,
    ui: UiSender,
    /// The profile's home directory: `~/.aiden/scripts` holds the global scripts.
    home: PathBuf,
}

impl DesktopScheduleAppDeps {
    fn scheduler(&self) -> Result<Arc<SchedulerHandle>, String> {
        scheduler_for(&self.stores).ok_or_else(|| STARTING.to_owned())
    }

    fn settings_value(&self) -> ScheduledTaskSettings {
        let doc = self.stores.settings.load().ok();
        let settings = doc.as_ref().and_then(|d| d.get("settings"));
        let get = |key: &str| settings.and_then(|s| s.get(key));
        let flag = |key: &str| get(key).and_then(JsonValue::as_bool);
        // TS `settingsValue(getSettings())`.
        ScheduledTaskSettings {
            enabled: flag("scheduledTasksEnabled") != Some(false),
            default_mode: match get("scheduledDefaultMode").and_then(JsonValue::as_str) {
                Some("script") => ScheduledTaskMode::Script,
                _ => ScheduledTaskMode::Llm,
            },
            default_permission: match get("scheduledDefaultPermission").and_then(JsonValue::as_str) {
                Some("full") => ScheduledTaskPermission::Full,
                _ => ScheduledTaskPermission::ReadOnly,
            },
            default_mcp_enabled: flag("scheduledDefaultMcpEnabled") == Some(true),
            default_notify: flag("scheduledDefaultNotify") != Some(false),
            keep_awake_while_working: flag("keepAwakeWhileWorking") != Some(false),
            keep_awake_for_bot_routines: flag("keepAwakeForBotRoutines") == Some(true),
            default_timezone: get("scheduledDefaultTimezone")
                .and_then(JsonValue::as_str)
                .and_then(|tz| aiden_schedule::tz::validate_timezone(tz).ok())
                .unwrap_or_else(aiden_schedule::system_timezone),
            chat_check_backs: flag("chatCheckBacks") != Some(false),
            quiet_hours: get("scheduledQuietHours").and_then(|v| serde_json::from_str(&aiden_json::to_string(v)).ok()),
            daily_notification_limit: get("scheduledDailyNotificationLimit")
                .and_then(JsonValue::as_i64)
                .and_then(|n| u32::try_from(n).ok()),
        }
    }

    fn workspace(&self, id: &str) -> Option<AppWorkspaceInfo> {
        let local = self.stores.local.load().ok()?;
        let record = local
            .get("workspaces")?
            .as_array()?
            .iter()
            .find(|w| w.get("id").and_then(JsonValue::as_str) == Some(id))?
            .clone();
        Some(AppWorkspaceInfo {
            id: id.to_owned(),
            name: record.get("name").and_then(JsonValue::as_str).unwrap_or_default().to_owned(),
            folder_path: PathBuf::from(record.get("folderPath").and_then(JsonValue::as_str).unwrap_or_default()),
            // Workspace records are normalized on load (`normalizeWorkspace`: `ask` when unset).
            permission: record.get("permission").and_then(JsonValue::as_str).unwrap_or("ask").to_owned(),
        })
    }
}

#[async_trait]
impl ScheduledTaskAppDeps for DesktopScheduleAppDeps {
    async fn list_tasks(&self) -> Result<Vec<ScheduledTask>, String> {
        Ok(self.scheduler()?.store.list().await)
    }

    async fn get_task(&self, id: &str) -> Result<Option<ScheduledTask>, String> {
        Ok(self.scheduler()?.store.get(id).await)
    }

    async fn list_runs(&self, id: &str) -> Result<Vec<ScheduledRun>, String> {
        Ok(self.scheduler()?.store.runs(id, 50).await)
    }

    async fn clear_origin_chat(
        &self,
        id: &str,
        expected_updated_at: Option<i64>,
    ) -> Result<Option<ScheduledTask>, String> {
        self.scheduler()?.store.clear_origin_chat(id, None, expected_updated_at).await
    }

    async fn save_task(
        &self,
        input: ScheduledTaskInput,
        expected_updated_at: Option<i64>,
    ) -> Result<ScheduledTask, String> {
        let options = ServiceMutationOptions { expected_updated_at, ..ServiceMutationOptions::default() };
        self.scheduler()?.core.save(input, options).await
    }

    async fn remove_task(&self, id: &str, expected_updated_at: Option<i64>) -> Result<(), String> {
        let options = ServiceMutationOptions { expected_updated_at, ..ServiceMutationOptions::default() };
        self.scheduler()?.core.remove(id, options).await
    }

    async fn pause_task(&self, id: &str, expected_updated_at: Option<i64>) -> Result<ScheduledTask, String> {
        let options = ServiceMutationOptions { expected_updated_at, ..ServiceMutationOptions::default() };
        self.scheduler()?.core.pause(id, options).await
    }

    async fn resume_task(&self, id: &str, expected_updated_at: Option<i64>) -> Result<ScheduledTask, String> {
        let scheduler = self.scheduler()?;
        let options = ServiceMutationOptions { expected_updated_at, ..ServiceMutationOptions::default() };
        let task = scheduler.core.resume(id, options).await?;
        scheduler.core.mark_streak_start(id).await;
        Ok(task)
    }

    /// TS `runNow(id, runId)`: a run with a caller's run id starts and answers at once; the run
    /// lands in its chat and the views refresh when it finishes.
    async fn run_now(&self, id: &str, options: LifecycleSaveOptions) -> Result<ScheduledRun, String> {
        let scheduler = self.scheduler()?;
        let task = scheduler.store.get(id).await.ok_or_else(|| "Scheduled task not found.".to_owned())?;
        // Every run gets its own id (TS `randomUUID()`): a shared `manual-<task>` id would make one
        // run's record replace another's.
        let run_id = options.run_id.unwrap_or_else(|| {
            format!("{MANUAL_RUN_ID_PREFIX}{}", crate::schedule_runtime::uuid_like(scheduler.store.now_ms()))
        });
        let mutation = ServiceMutationOptions {
            expected_updated_at: options.expected_updated_at,
            run_id: Some(run_id.clone()),
            ..ServiceMutationOptions::default()
        };
        let core = Arc::clone(&scheduler.core);
        let ui = self.ui.clone();
        let task_id = task.id.clone();
        drop(scheduler.handle.spawn(async move {
            if let Err(message) = core.run_now(&task_id, mutation).await {
                ui.try_send(UiEvent::App(AppEvent::Scheduled(ScheduleUiEvent::RunNowFailed { message })));
            }
            ui.try_send(UiEvent::App(AppEvent::Scheduled(ScheduleUiEvent::Changed)));
        }));
        let now = scheduler.store.now_ms();
        Ok(ScheduledRun {
            id: run_id,
            task_id: task.id,
            started_at: now,
            finished_at: now,
            result: ScheduledRunResult::Success,
            output: String::new(),
            error: None,
            chat_id: task.chat_id,
            cancelled: None,
            skip_reason: None,
            by_hand: Some(true),
        })
    }

    /// The kill switch, as `schedule_runtime::set_globally_enabled`: on re-arms from now.
    async fn set_global_enabled(&self, enabled: bool) -> Result<(), String> {
        let scheduler = self.scheduler()?;
        scheduler.core.set_global_enabled(enabled).await?;
        scheduler.rearm.notify_one();
        Ok(())
    }

    async fn get_settings(&self) -> Result<ScheduledTaskSettings, String> {
        Ok(self.settings_value())
    }

    /// `configStore.setSettings(scheduledSettingsPatch(input))`: `Some(None)` clears a key.
    async fn apply_settings_patch(&self, patch: ScheduledSettingsPatch) -> Result<ScheduledTaskSettings, String> {
        let mut set: Vec<(&str, Option<JsonValue>)> = Vec::new();
        if let Some(enabled) = patch.scheduled_tasks_enabled {
            set.push(("scheduledTasksEnabled", Some(enabled.into())));
        }
        if let Some(mode) = patch.scheduled_default_mode {
            let mode = if mode == ScheduledTaskMode::Script { "script" } else { "llm" };
            set.push(("scheduledDefaultMode", Some(mode.into())));
        }
        if let Some(permission) = patch.scheduled_default_permission {
            let permission = if permission == ScheduledTaskPermission::Full { "full" } else { "read-only" };
            set.push(("scheduledDefaultPermission", Some(permission.into())));
        }
        if let Some(mcp) = patch.scheduled_default_mcp_enabled {
            set.push(("scheduledDefaultMcpEnabled", Some(mcp.into())));
        }
        if let Some(notify) = patch.scheduled_default_notify {
            set.push(("scheduledDefaultNotify", Some(notify.into())));
        }
        if let Some(check_backs) = patch.chat_check_backs {
            set.push(("chatCheckBacks", check_backs.map(JsonValue::from)));
        }
        if let Some(keep_awake) = patch.keep_awake_while_working {
            set.push(("keepAwakeWhileWorking", keep_awake.map(JsonValue::from)));
        }
        if let Some(keep_awake) = patch.keep_awake_for_bot_routines {
            set.push(("keepAwakeForBotRoutines", keep_awake.map(JsonValue::from)));
        }
        if let Some(timezone) = patch.scheduled_default_timezone {
            set.push(("scheduledDefaultTimezone", Some(timezone.as_str().into())));
        }
        if let Some(quiet) = patch.scheduled_quiet_hours {
            let mut obj = Object::new();
            obj.insert("enabled", quiet.enabled.into());
            obj.insert("start", quiet.start.as_str().into());
            obj.insert("end", quiet.end.as_str().into());
            set.push(("scheduledQuietHours", Some(JsonValue::Object(obj))));
        }
        if let Some(limit) = patch.scheduled_daily_notification_limit {
            set.push(("scheduledDailyNotificationLimit", Some(JsonValue::from(f64::from(limit)))));
        }
        self.stores
            .settings
            .mutate(|document| {
                let Some(root) = document.as_object_mut() else { return Ok(()) };
                if !matches!(root.get("settings"), Some(JsonValue::Object(_))) {
                    root.insert("settings", JsonValue::Object(Object::new()));
                }
                if let Some(settings) = root.get_mut("settings").and_then(JsonValue::as_object_mut) {
                    for (key, value) in &set {
                        match value {
                            Some(value) => {
                                settings.insert(*key, value.clone());
                            }
                            None => {
                                settings.remove(key);
                            }
                        }
                    }
                }
                Ok(())
            })
            .map_err(|error| error.to_string())?;
        Ok(self.settings_value())
    }

    async fn get_workspace(&self, id: &str) -> Option<AppWorkspaceInfo> {
        self.workspace(id)
    }

    /// The configured servers; `mcpServers()` keeps the enabled ones that offer tools.
    async fn list_mcp_servers(&self) -> Vec<AppMcpServer> {
        let Ok(scheduler) = self.scheduler() else { return Vec::new() };
        scheduler
            .mcp
            .configured_servers()
            .into_iter()
            .map(|server| AppMcpServer {
                hidden: server.exposure == aiden_mcp::exposure::McpExposure::Hidden,
                id: server.id,
                name: server.name,
                enabled: server.enabled,
                allowed_workspace_ids: server.allowed_workspace_ids,
            })
            .collect()
    }

    async fn list_scripts(&self, workspace_id: Option<&str>) -> Result<Vec<String>, String> {
        let root = match workspace_id {
            Some(id) => Some(self.workspace(id).ok_or_else(|| format!("Workspace {id} not found."))?.folder_path),
            None => None,
        };
        aiden_schedule::script::list_scheduled_scripts(root.as_deref(), Some(self.home.as_path()))
    }

    /// `notifyChanged`: `schedule:updated` refreshes the Scheduled view and Settings.
    fn notify_changed(&self) {
        self.ui.try_send(UiEvent::App(AppEvent::Scheduled(ScheduleUiEvent::Changed)));
    }

    async fn test_codemode(
        &self,
        input: aiden_schedule::application::AppTestCodemodeInput,
        workspace: Option<&AppWorkspaceInfo>,
    ) -> Result<aiden_schedule::trigger::ScheduledTaskCodemodeTestResult, String> {
        self.scheduler()?.checks.test(input, workspace.map(|workspace| workspace.folder_path.as_path())).await
    }

    /// Through a connection that is already open; it never connects.
    async fn list_mcp_events(&self, server_id: &str) -> Result<Vec<McpPushEventDescriptor>, String> {
        let Some(client) = self.scheduler()?.mcp.live_client_if_connected(server_id) else { return Ok(Vec::new()) };
        list_mcp_push_events(server_id, &McpClientPushAdapter(client)).await
    }
}

/// The Remote schedule service's application port over the shared application service.
struct DesktopRemoteScheduleApp {
    app: ScheduledTaskApplicationService,
    deps: Arc<DesktopScheduleAppDeps>,
    models: RemoteModels,
    /// TS `settingsTail`: one settings change at a time.
    settings_lock: tokio::sync::Mutex<()>,
}

#[async_trait]
impl RemoteScheduleAppPort for DesktopRemoteScheduleApp {
    async fn list(&self) -> Result<Vec<ScheduledTask>, String> {
        self.app.list().await
    }

    async fn get(&self, id: &str) -> Result<ScheduledTask, String> {
        self.app.get(id).await
    }

    async fn save(
        &self,
        mut input: ScheduledTaskInput,
        expected_revision: Option<&str>,
    ) -> Result<ScheduledTask, String> {
        let selection = input.script_selection.take();
        self.app.save(input, selection.as_deref(), expected_revision).await
    }

    async fn remove(&self, id: &str, expected_revision: Option<&str>) -> Result<(), String> {
        self.app.remove(id, expected_revision).await
    }

    async fn pause(&self, id: &str, expected_revision: Option<&str>) -> Result<ScheduledTask, String> {
        self.app.pause(id, expected_revision).await
    }

    async fn resume(&self, id: &str, expected_revision: Option<&str>) -> Result<ScheduledTask, String> {
        self.app.resume(id, expected_revision).await
    }

    async fn run_now(&self, id: &str, run_id: &str, expected_revision: Option<&str>) -> Result<(), String> {
        self.app.run_now(id, Some(run_id.to_owned()), expected_revision).await.map(drop)
    }

    async fn runs(&self, id: &str) -> Result<Vec<ScheduledRun>, String> {
        self.app.runs(id).await
    }

    fn preview(&self, cron: &str, timezone: &str, count: usize) -> Result<Vec<i64>, String> {
        let now = scheduler_for(&self.deps.stores).map_or_else(
            || aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()),
            |scheduler| scheduler.store.now_ms(),
        );
        aiden_schedule::cron::next_scheduled_runs(cron, timezone, count, now)
    }

    /// TS `scripts(workspaceId)`: an unknown workspace is refused.
    async fn scripts(&self, workspace_id: Option<&str>) -> Result<Vec<String>, String> {
        self.deps.list_scripts(workspace_id).await
    }

    async fn prepare_script(
        &self,
        script: &str,
        workspace_id: Option<&str>,
    ) -> Result<PreparedScriptSelection, String> {
        if let Some(id) = workspace_id
            && self.deps.workspace(id).is_none()
        {
            return Err("Choose an available workspace.".to_owned());
        }
        self.app.prepare_script(script, workspace_id).await
    }

    fn existing_script_selection(&self, task: &ScheduledTask) -> PreparedScriptSelection {
        self.app.existing_script_selection(task)
    }

    async fn mcp_servers(&self) -> Result<Vec<RemoteMcpServerItem>, String> {
        Ok(self.app.mcp_servers().await)
    }

    async fn settings(&self) -> Result<RevisionedSettings, String> {
        self.app.settings().await
    }

    /// TS `updateSettings(revision, patch, { revisionOf })`: the phone's revision covers only the
    /// fields it sees (the settings view, or the keep-awake switch).
    async fn update_settings(
        &self,
        expected_revision: &str,
        patch: Map<String, Value>,
        keep_awake_revision: bool,
    ) -> Result<RevisionedSettings, String> {
        let revision_of =
            if keep_awake_revision { remote_keep_awake_revision } else { remote_scheduled_settings_revision };
        let _serial = self.settings_lock.lock().await;
        let current = self.deps.settings_value();
        if revision_of(&current) != expected_revision {
            return Err("Scheduled-task settings changed. Refresh them before trying again.".to_owned());
        }
        let parsed = scheduled_settings_patch(&patch, aiden_schedule::tz::validate_timezone)?;
        if parsed == ScheduledSettingsPatch::default() {
            return Err("At least one scheduled-task setting must change.".to_owned());
        }
        let next = self.deps.apply_settings_patch(parsed).await?;
        if next.enabled != current.enabled {
            self.deps.set_global_enabled(next.enabled).await?;
        }
        self.deps.notify_changed();
        Ok(RevisionedSettings { revision: revision_of(&next), value: next })
    }

    fn is_running(&self, id: &str) -> bool {
        scheduler_for(&self.deps.stores).is_some_and(|scheduler| scheduler.core.try_is_running(id))
    }

    async fn resolve_model(
        &self,
        provider_id: Option<&str>,
        model_id: Option<&str>,
    ) -> Result<ResolvedRemoteModel, String> {
        let resolved = self.models.resolve(provider_id, model_id, false).map_err(|error| error.to_string())?;
        Ok(ResolvedRemoteModel { provider_id: resolved.provider_id, model_id: resolved.model_id })
    }

    async fn test_codemode(
        &self,
        input: aiden_schedule::application::AppTestCodemodeInput,
    ) -> Result<aiden_schedule::trigger::ScheduledTaskCodemodeTestResult, String> {
        self.app.test_codemode(input).await
    }

    fn supports_test_check(&self) -> bool {
        true
    }
}

/// The window's `scheduledTaskApplicationService`: one per profile, so the foreground script
/// Review's receipts outlive a single save, as the TS module singleton's do.
pub(crate) fn desktop_schedule_app(
    stores: Arc<PortableConfigStores>,
    ui: UiSender,
    home: PathBuf,
) -> ScheduledTaskApplicationService {
    let deps = Arc::new(DesktopScheduleAppDeps { stores, ui, home });
    ScheduledTaskApplicationService::new(deps as Arc<dyn ScheduledTaskAppDeps>)
}

/// The desktop host's `/scheduled-tasks*` and `/server/keep-awake` port. Keep-awake is
/// `hostPlatformCapabilities().keepAwake` (macOS and Linux); the switch is the scheduled-task
/// setting the window's Settings → Scheduled tasks shows.
pub fn desktop_schedules_port(
    stores: Arc<PortableConfigStores>,
    ui: UiSender,
    home: PathBuf,
    models: RemoteModels,
    keep_awake: RemoteKeepAwakeHost,
) -> Arc<dyn SchedulesPort> {
    let deps = Arc::new(DesktopScheduleAppDeps { stores, ui, home });
    let app = ScheduledTaskApplicationService::new(Arc::clone(&deps) as Arc<dyn ScheduledTaskAppDeps>);
    let port = Arc::new(DesktopRemoteScheduleApp { app, deps, models, settings_lock: tokio::sync::Mutex::new(()) });
    Arc::new(ScheduleServicePort::new(AidenRemoteScheduleService::new(port, None, Some(keep_awake))))
}
