//! Shared scheduled-task application service (used by both Desktop IPC and Remote API).
//!
//! Mirrors `main/services/scheduled-task-application-service.ts`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::Mutex;

use crate::codemode::{
    CodemodeAstScanResult, ScheduledCodemodeEventInput, create_scheduled_codemode_binding, scan_scheduled_codemode_ast,
};
use crate::mcp_push::McpPushEventDescriptor;
use crate::remote_schedules::{
    PreparedScriptSelection, RemoteMcpServerItem, RevisionedSettings, scheduled_settings_revision,
    scheduled_task_revision,
};
use crate::script::{ScriptLookupInput, assert_scheduled_script_binding, bind_scheduled_script};
use crate::settings::ScheduledSettingsPatch;
use crate::store_validation::trigger_codemode_code;
use crate::trigger::{ScheduledTaskCodemodeTestResult, ScheduledTaskTrigger, ScheduledTaskWatchSource};
use crate::types::{
    ScheduledMcpServerBinding, ScheduledRun, ScheduledScriptBinding, ScheduledTask, ScheduledTaskInput,
    ScheduledTaskMode, ScheduledTaskPermission, ScheduledTaskSettings,
};

/// Input for [`ScheduledTaskApplicationService::test_codemode`].
#[derive(Debug, Clone)]
pub struct AppTestCodemodeInput {
    pub code: String,
    pub args: Option<serde_json::Value>,
    pub state: Option<serde_json::Value>,
    pub event: Option<ScheduledCodemodeEventInput>,
    pub workspace_id: Option<String>,
    pub mcp_server_ids: Option<Vec<String>>,
    pub mcp_server_bindings: Option<Vec<ScheduledMcpServerBinding>>,
    pub permission: ScheduledTaskPermission,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppWorkspaceInfo {
    pub id: String,
    pub name: String,
    pub folder_path: PathBuf,
    /// The workspace's file access (`WorkspacePermission`); `none` has no local access, so no
    /// script inventory and no scheduled task runs in it.
    pub permission: String,
}

impl AppWorkspaceInfo {
    fn has_local_access(&self) -> bool {
        self.permission != "none"
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppMcpServer {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub hidden: bool,
    /// The only workspaces that may use it; empty for any.
    pub allowed_workspace_ids: Vec<String>,
}

/// `validateMcpSelection` (`selectedMcpServers`): each server is on, offered, and allowed in the task's
/// project if it is kept for some.
fn validate_mcp_selection(
    configured: &[AppMcpServer],
    server_ids: &[String],
    workspace_id: Option<&str>,
) -> Result<(), String> {
    for id in server_ids {
        let Some(server) = configured.iter().find(|server| &server.id == id) else {
            return Err(format!("The approved MCP server \"{id}\" no longer exists."));
        };
        let name = &server.name;
        if !server.enabled {
            return Err(format!("MCP server \"{name}\" is disabled."));
        }
        if server.hidden {
            return Err(format!(
                "MCP server \"{name}\" is off for the model. Turn it on in Settings → Skills & Connectors → Connectors or edit this task."
            ));
        }
        let allowed = &server.allowed_workspace_ids;
        if !allowed.is_empty() && !workspace_id.is_some_and(|id| allowed.iter().any(|allowed| allowed == id)) {
            return Err(format!(
                "MCP server \"{name}\" is restricted to a specific workspace and cannot be used here."
            ));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Default)]
pub struct LifecycleSaveOptions {
    pub expected_updated_at: Option<i64>,
    pub run_id: Option<String>,
}

#[async_trait]
pub trait ScheduledTaskAppDeps: Send + Sync {
    async fn list_tasks(&self) -> Result<Vec<ScheduledTask>, String>;
    async fn get_task(&self, id: &str) -> Result<Option<ScheduledTask>, String>;
    async fn list_runs(&self, id: &str) -> Result<Vec<ScheduledRun>, String>;
    async fn clear_origin_chat(
        &self,
        id: &str,
        expected_updated_at: Option<i64>,
    ) -> Result<Option<ScheduledTask>, String>;

    async fn save_task(
        &self,
        input: ScheduledTaskInput,
        expected_updated_at: Option<i64>,
    ) -> Result<ScheduledTask, String>;
    async fn remove_task(&self, id: &str, expected_updated_at: Option<i64>) -> Result<(), String>;
    async fn pause_task(&self, id: &str, expected_updated_at: Option<i64>) -> Result<ScheduledTask, String>;
    async fn resume_task(&self, id: &str, expected_updated_at: Option<i64>) -> Result<ScheduledTask, String>;
    async fn run_now(&self, id: &str, options: LifecycleSaveOptions) -> Result<ScheduledRun, String>;
    async fn set_global_enabled(&self, enabled: bool) -> Result<(), String>;

    async fn get_settings(&self) -> Result<ScheduledTaskSettings, String>;
    async fn apply_settings_patch(&self, patch: ScheduledSettingsPatch) -> Result<ScheduledTaskSettings, String>;
    async fn get_workspace(&self, id: &str) -> Option<AppWorkspaceInfo>;
    async fn list_mcp_servers(&self) -> Vec<AppMcpServer>;
    async fn list_scripts(&self, workspace_id: Option<&str>) -> Result<Vec<String>, String>;
    fn home_directory(&self) -> Option<PathBuf> {
        None
    }
    fn notify_changed(&self) {}
    fn chat_check_backs_changed(&self, _enabled: bool) {}
    /// Runs a checked **Test check** request with the tools of the project, or of the connectors,
    /// it names; an error if the project's folder is gone.
    async fn test_codemode(&self, _input: AppTestCodemodeInput) -> Result<ScheduledTaskCodemodeTestResult, String> {
        Err("Codemode check testing is not available here.".to_owned())
    }
    async fn list_mcp_events(&self, _server_id: &str) -> Result<Vec<McpPushEventDescriptor>, String> {
        Ok(Vec::new())
    }
}

#[derive(Debug, Clone)]
struct IssuedScriptReceipt {
    script: String,
    workspace_id: Option<String>,
    binding: ScheduledScriptBinding,
}

fn is_bot_routine(task: &ScheduledTask) -> bool {
    task.bot_id.is_some()
}

fn task_script_name(input: &ScheduledTaskInput) -> Option<&str> {
    if input.mode == Some(ScheduledTaskMode::Script) {
        return input.script.as_deref();
    }
    if let Some(Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Script { script }, .. })) =
        &input.trigger
    {
        return Some(script.as_str());
    }
    None
}

pub struct ScheduledTaskApplicationService {
    deps: Arc<dyn ScheduledTaskAppDeps>,
    receipts: Mutex<HashMap<String, IssuedScriptReceipt>>,
    lifecycle_lock: Mutex<()>,
}

impl ScheduledTaskApplicationService {
    pub fn new(deps: Arc<dyn ScheduledTaskAppDeps>) -> Self {
        Self { deps, receipts: Mutex::new(HashMap::new()), lifecycle_lock: Mutex::new(()) }
    }

    async fn get_generic_task(&self, id: &str) -> Result<ScheduledTask, String> {
        let Some(task) = self.deps.get_task(id).await? else {
            return Err("Scheduled task not found.".to_string());
        };
        if is_bot_routine(&task) {
            return Err("Scheduled task not found.".to_string());
        }
        Ok(task)
    }

    fn verify_revision(task: &ScheduledTask, revision: Option<&str>) -> Result<Option<i64>, String> {
        match revision {
            Some(rev) => {
                if scheduled_task_revision(task) != rev {
                    return Err("This automation changed. Reload and try again.".to_string());
                }
                Ok(Some(task.updated_at))
            }
            None => Ok(Some(task.updated_at)),
        }
    }

    pub async fn list(&self) -> Result<Vec<ScheduledTask>, String> {
        let all = self.deps.list_tasks().await?;
        Ok(all.into_iter().filter(|t| !is_bot_routine(t)).collect())
    }

    pub async fn get(&self, id: &str) -> Result<ScheduledTask, String> {
        self.get_generic_task(id).await
    }

    pub async fn runs(&self, id: &str) -> Result<Vec<ScheduledRun>, String> {
        let _ = self.get_generic_task(id).await?;
        self.deps.list_runs(id).await
    }

    /// TS `scripts(workspaceId)`: the script inventory a task in `workspace_id` may run (an
    /// unknown workspace is an error, from `listScripts`).
    pub async fn scripts(&self, workspace_id: Option<&str>) -> Result<Vec<String>, String> {
        if let Some(id) = workspace_id {
            let workspace = self.deps.get_workspace(id).await.ok_or_else(|| format!("Workspace {id} not found."))?;
            if !workspace.has_local_access() {
                return Err("This workspace does not allow script inventory access.".to_owned());
            }
        }
        self.deps.list_scripts(workspace_id).await
    }

    pub async fn prepare_script(
        &self,
        script: &str,
        workspace_id: Option<&str>,
    ) -> Result<PreparedScriptSelection, String> {
        // TS `prepareScript`: a workspace that is gone or has no local access can't bind a script.
        if let Some(id) = workspace_id
            && !self.deps.get_workspace(id).await.is_some_and(|workspace| workspace.has_local_access())
        {
            return Err("Choose an available workspace.".to_owned());
        }
        let available = self.deps.list_scripts(workspace_id).await?;
        if !available.iter().any(|s| s == script) {
            return Err(format!("Script \"{script}\" is not in the allowed script inventory."));
        }
        let ws_root = match workspace_id {
            Some(id) => self.deps.get_workspace(id).await.map(|w| w.folder_path),
            None => None,
        };
        let binding = bind_scheduled_script(&ScriptLookupInput {
            script: script.to_string(),
            workspace_root: ws_root,
            home_directory: self.deps.home_directory(),
        })?;
        let label =
            if binding.location == "workspace" { format!("Workspace: {script}") } else { format!("Global: {script}") };
        let mut rand_bytes = [0u8; 16];
        if getrandom::fill(&mut rand_bytes).is_err() {
            return Err("Failed to generate script selection receipt.".to_string());
        }
        let token: String = rand_bytes.iter().map(|b| format!("{b:02x}")).collect();
        self.receipts.lock().await.insert(
            token.clone(),
            IssuedScriptReceipt { script: script.to_string(), workspace_id: workspace_id.map(str::to_string), binding },
        );
        Ok(PreparedScriptSelection { selection: token, label })
    }

    /// NOTE R-remote/F5: TS `existingScriptSelection(task)` (`rememberScript` with the task's
    /// reviewed binding): a receipt that lets an edit keep the task's current script. Synchronous
    /// like TS; a task without a binding gets an unregistered token, which `save` refuses.
    pub fn existing_script_selection(&self, task: &ScheduledTask) -> PreparedScriptSelection {
        let script = crate::store::scheduled_task_script_name(task).unwrap_or_default().to_owned();
        let mut rand_bytes = [0u8; 16];
        getrandom::fill(&mut rand_bytes).ok();
        let token: String = rand_bytes.iter().map(|b| format!("{b:02x}")).collect();
        let label = match &task.script_binding {
            Some(binding) if binding.location == "workspace" => format!("Workspace: {script}"),
            Some(_) => format!("Global: {script}"),
            None => format!("{script} · Review required"),
        };
        if let Some(binding) = task.script_binding.clone()
            && let Ok(mut receipts) = self.receipts.try_lock()
        {
            // TS keeps at most 1024 remembered selections.
            if receipts.len() >= 1024
                && let Some(oldest) = receipts.keys().next().cloned()
            {
                receipts.remove(&oldest);
            }
            receipts.insert(
                token.clone(),
                IssuedScriptReceipt { script, workspace_id: task.workspace_id.clone(), binding },
            );
        }
        PreparedScriptSelection { selection: token, label }
    }

    pub async fn save(
        &self,
        mut input: ScheduledTaskInput,
        script_selection: Option<&str>,
        expected_revision: Option<&str>,
    ) -> Result<ScheduledTask, String> {
        let _guard = self.lifecycle_lock.lock().await;
        let existing = match input.id.as_deref() {
            Some(id) => Some(self.get_generic_task(id).await?),
            None => None,
        };
        let expected_updated_at = match &existing {
            Some(existing) => Self::verify_revision(existing, expected_revision)?,
            None => None,
        };

        // TS `validateInput`: a project or MCP servers, a workspace that exists and allows local
        // access, and only servers a schedule may use.
        let server_ids = input.mcp_server_ids.as_deref().unwrap_or_default();
        if input.workspace_id.as_deref().is_some_and(|id| !id.is_empty()) && !server_ids.is_empty() {
            return Err("Scheduled tasks must choose either one project or MCP servers, not both.".to_owned());
        }
        if let Some(id) = input.workspace_id.as_deref() {
            let workspace = self.deps.get_workspace(id).await.ok_or_else(|| format!("Workspace {id} not found."))?;
            if !workspace.has_local_access() {
                return Err("Scheduled tasks require a workspace with local access.".to_owned());
            }
        }
        if !server_ids.is_empty() {
            validate_mcp_selection(&self.deps.list_mcp_servers().await, server_ids, input.workspace_id.as_deref())?;
        }
        let trigger = match &input.trigger {
            Some(trigger) => trigger.as_ref(),
            None => existing.as_ref().and_then(|existing| existing.trigger.as_ref()),
        };
        // An event trigger may listen to a server kept for the task's own project, and no other.
        if let Some(ScheduledTaskTrigger::McpEvent { server_id, .. }) = trigger {
            let servers = self.deps.list_mcp_servers().await;
            validate_mcp_selection(&servers, std::slice::from_ref(server_id), input.workspace_id.as_deref())?;
        }
        // The code a saved task runs is approved as it is now, never as the caller says it was.
        let now = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new());
        let approve = |code: Option<&str>| code.map(|code| create_scheduled_codemode_binding(code, now)).transpose();
        let precheck = match &input.precheck {
            Some(precheck) => precheck.as_ref(),
            None => existing.as_ref().and_then(|existing| existing.precheck.as_ref()),
        };
        let codemode_binding = approve(trigger_codemode_code(trigger))?;
        let precheck_binding = approve(precheck.map(|precheck| precheck.code.as_str()))?;
        input.codemode_binding = codemode_binding;
        input.precheck_binding = precheck_binding;
        if let Some(script_name) = task_script_name(&input).map(str::to_string) {
            let available = self.deps.list_scripts(input.workspace_id.as_deref()).await?;
            if !available.iter().any(|s| s == &script_name) {
                return Err(format!("Script \"{script_name}\" is not in the allowed script inventory."));
            }
            let Some(token) = script_selection else {
                return Err("Review and save the script before enabling it.".to_string());
            };
            let receipt = self
                .receipts
                .lock()
                .await
                .remove(token)
                .ok_or_else(|| "Review and save the script before enabling it.".to_string())?;
            if receipt.script != script_name || receipt.workspace_id != input.workspace_id {
                return Err("Review and save the script before enabling it.".to_string());
            }
            let ws_root = match input.workspace_id.as_deref() {
                Some(id) => self.deps.get_workspace(id).await.map(|w| w.folder_path),
                None => None,
            };
            assert_scheduled_script_binding(Some(&receipt.binding), Some(ws_root.as_deref()), Some(&script_name))
                .map_err(|_| "Review and save the script before enabling it.".to_string())?;
            input.script_binding = Some(receipt.binding);
        }

        let saved = self.deps.save_task(input, expected_updated_at).await?;
        self.deps.notify_changed();
        Ok(saved)
    }

    pub async fn pause(&self, id: &str, expected_revision: Option<&str>) -> Result<ScheduledTask, String> {
        let _guard = self.lifecycle_lock.lock().await;
        let existing = self.get_generic_task(id).await?;
        let expected_updated_at = Self::verify_revision(&existing, expected_revision)?;
        let paused = self.deps.pause_task(id, expected_updated_at).await?;
        self.deps.notify_changed();
        Ok(paused)
    }

    pub async fn resume(&self, id: &str, expected_revision: Option<&str>) -> Result<ScheduledTask, String> {
        let _guard = self.lifecycle_lock.lock().await;
        let existing = self.get_generic_task(id).await?;
        let expected_updated_at = Self::verify_revision(&existing, expected_revision)?;
        let resumed = self.deps.resume_task(id, expected_updated_at).await?;
        self.deps.notify_changed();
        Ok(resumed)
    }

    pub async fn remove(&self, id: &str, expected_revision: Option<&str>) -> Result<(), String> {
        let _guard = self.lifecycle_lock.lock().await;
        let existing = self.get_generic_task(id).await?;
        let expected_updated_at = Self::verify_revision(&existing, expected_revision)?;
        self.deps.remove_task(id, expected_updated_at).await?;
        self.deps.notify_changed();
        Ok(())
    }

    pub async fn run_now(
        &self,
        id: &str,
        run_id: Option<String>,
        expected_revision: Option<&str>,
    ) -> Result<ScheduledRun, String> {
        // No lifecycle lock: a run may take hours, and it must not hold up a pause or an edit.
        let existing = self.get_generic_task(id).await?;
        let expected_updated_at = Self::verify_revision(&existing, expected_revision)?;
        self.deps.run_now(id, LifecycleSaveOptions { expected_updated_at, run_id }).await
    }

    pub async fn use_own_chat(&self, id: &str, expected_revision: Option<&str>) -> Result<ScheduledTask, String> {
        let _guard = self.lifecycle_lock.lock().await;
        let existing = self.get_generic_task(id).await?;
        let expected_updated_at = Self::verify_revision(&existing, expected_revision)?;
        if existing.origin_chat_id.is_none() {
            return Ok(existing);
        }
        let updated = self.deps.clear_origin_chat(id, expected_updated_at).await?.unwrap_or(existing);
        self.deps.notify_changed();
        Ok(updated)
    }

    pub async fn mcp_servers(&self) -> Vec<RemoteMcpServerItem> {
        self.deps
            .list_mcp_servers()
            .await
            .into_iter()
            .filter(|s| s.enabled && !s.hidden && s.allowed_workspace_ids.is_empty())
            .map(|s| RemoteMcpServerItem { id: s.id, name: s.name })
            .collect()
    }

    /// `testCodemode`: a script that doesn't parse says so before anything else is looked at. One
    /// that calls no tools needs neither its project nor its connectors, as in its real run.
    pub async fn test_codemode(
        &self,
        mut input: AppTestCodemodeInput,
    ) -> Result<ScheduledTaskCodemodeTestResult, String> {
        match scan_scheduled_codemode_ast(&input.code) {
            CodemodeAstScanResult::Err { error, .. } => return Ok(ScheduledTaskCodemodeTestResult::refused(error)),
            CodemodeAstScanResult::Ok { tools, .. } if tools.is_empty() => {
                (input.workspace_id, input.mcp_server_ids, input.mcp_server_bindings) = (None, None, None);
                return self.deps.test_codemode(input).await;
            }
            CodemodeAstScanResult::Ok { .. } => {}
        }
        input.workspace_id = input.workspace_id.map(|id| id.trim().to_owned()).filter(|id| !id.is_empty());
        let ids = input.mcp_server_ids.clone().unwrap_or_default();
        if input.workspace_id.is_some() && !ids.is_empty() {
            return Err("Scheduled tasks must choose either one project or MCP servers, not both.".to_owned());
        }
        if let Some(id) = input.workspace_id.as_deref() {
            let found = self.deps.get_workspace(id).await.ok_or_else(|| format!("Workspace {id} not found."))?;
            if !found.has_local_access() {
                return Err("Scheduled tasks require a workspace with local access.".to_owned());
            }
        }
        if !ids.is_empty() {
            if input.permission == ScheduledTaskPermission::ReadOnly {
                // The run gives such a task no connector, so its script hears "unavailable" here too.
                (input.mcp_server_ids, input.mcp_server_bindings) = (None, None);
            } else {
                validate_mcp_selection(&self.deps.list_mcp_servers().await, &ids, None)?;
            }
        }
        self.deps.test_codemode(input).await
    }

    pub async fn list_mcp_events(&self, server_id: &str) -> Result<Vec<McpPushEventDescriptor>, String> {
        let id = server_id.trim();
        if id.is_empty() {
            return Err("Expected a non-empty string for \"serverId\".".to_owned());
        }
        let configured = self.deps.list_mcp_servers().await;
        let Some(server) = configured.iter().find(|s| s.id == id) else {
            return Ok(Vec::new());
        };
        if !server.enabled || server.hidden {
            return Ok(Vec::new());
        }
        self.deps.list_mcp_events(id).await
    }

    pub async fn settings(&self) -> Result<RevisionedSettings, String> {
        let current = self.deps.get_settings().await?;
        let revision = scheduled_settings_revision(&current);
        Ok(RevisionedSettings { value: current, revision })
    }

    /// `revision_of` is the revision the caller sees: a phone knows only some of the settings, and
    /// one it can't see doesn't make its save fail as "changed".
    pub async fn update_settings(
        &self,
        expected_revision: &str,
        patch: ScheduledSettingsPatch,
        revision_of: fn(&ScheduledTaskSettings) -> String,
    ) -> Result<RevisionedSettings, String> {
        let _guard = self.lifecycle_lock.lock().await;
        let current = self.deps.get_settings().await?;
        if revision_of(&current) != expected_revision {
            return Err("Scheduled-task settings changed. Refresh them before trying again.".to_owned());
        }
        if patch == ScheduledSettingsPatch::default() {
            return Err("At least one scheduled-task setting must change.".to_owned());
        }
        let updated = self.deps.apply_settings_patch(patch).await?;
        if updated.enabled != current.enabled {
            self.deps.set_global_enabled(updated.enabled).await?;
        }
        if updated.chat_check_backs != current.chat_check_backs {
            self.deps.chat_check_backs_changed(updated.chat_check_backs);
        }
        self.deps.notify_changed();
        Ok(RevisionedSettings { revision: revision_of(&updated), value: updated })
    }
}
