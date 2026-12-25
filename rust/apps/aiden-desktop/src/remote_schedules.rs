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
use aiden_remote_host::operations::OperationLedger;
use aiden_remote_host::ports::SchedulesPort;
use aiden_remote_server::catalog::RemoteModels;
use aiden_remote_server::schedules::{SavedScheduleOperations, ScheduleServicePort};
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
use aiden_schedule::settings::{ScheduledSettingsPatch, scheduled_settings_patch, scheduled_settings_value};
use aiden_schedule::types::{ScheduledRun, ScheduledTask, ScheduledTaskInput, ScheduledTaskSettings};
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
        scheduled_settings_value(|key| serde_json::from_str(&aiden_json::to_string(settings?.get(key)?)).ok())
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
        let (task_id, started) = (task.id.clone(), run_id.clone());
        drop(scheduler.handle.spawn(async move {
            let result = Box::new(core.run_now(&task_id, mutation).await);
            ui.try_send(UiEvent::App(AppEvent::Scheduled(ScheduleUiEvent::RunNowEnded { run_id: started, result })));
            ui.try_send(UiEvent::App(AppEvent::Scheduled(ScheduleUiEvent::Changed)));
        }));
        Ok(ScheduledRun::started(task, run_id, scheduler.store.now_ms()))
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
        let set = patch.stored();
        self.stores
            .settings
            .mutate(|document| {
                let Some(root) = document.as_object_mut() else { return Ok(()) };
                if !matches!(root.get("settings"), Some(JsonValue::Object(_))) {
                    root.insert("settings", JsonValue::Object(Object::new()));
                }
                if let Some(settings) = root.get_mut("settings").and_then(JsonValue::as_object_mut) {
                    for (key, value) in &set {
                        match value.as_ref().and_then(|value| aiden_json::parse(&value.to_string()).ok()) {
                            Some(value) => {
                                settings.insert(*key, value);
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
        let parsed = scheduled_settings_patch(&patch, aiden_schedule::tz::validate_timezone)?;
        self.app.update_settings(expected_revision, parsed, revision_of).await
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
    operations: &OperationLedger,
) -> Arc<dyn SchedulesPort> {
    let deps = Arc::new(DesktopScheduleAppDeps { stores, ui, home });
    let app = ScheduledTaskApplicationService::new(Arc::clone(&deps) as Arc<dyn ScheduledTaskAppDeps>);
    let port = Arc::new(DesktopRemoteScheduleApp { app, deps, models });
    let service = AidenRemoteScheduleService::new(port, None, Some(keep_awake))
        .with_operations(Arc::new(SavedScheduleOperations::new(operations)));
    Arc::new(ScheduleServicePort::new(service))
}
