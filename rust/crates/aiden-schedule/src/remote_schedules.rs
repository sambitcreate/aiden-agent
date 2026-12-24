//! Remote schedules service and projections for `D-remote-c` / Aiden Remote v1.
//!
//! 1:1 port of `main/services/aiden-remote-schedules.ts` and revision helpers from
//! `main/services/scheduled-task-application-service.ts`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use aiden_core::{Clock, SystemClock};
use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use tokio::sync::Mutex;

use crate::application::AppTestCodemodeInput;
use crate::guard::{ScheduledTaskExecutionBoundary, assert_assistant_schedule_execution_boundary};
use crate::settings::{parse_scheduled_daily_notification_limit, parse_scheduled_quiet_hours};
use crate::trigger::{
    ScheduledTaskCodemodePrecheck, ScheduledTaskCodemodeTestResult, ScheduledTaskTrigger, ScheduledTaskWatchSource,
    format_scheduled_task_trigger_label, validate_script_name,
};
use crate::types::{
    ScheduledRun, ScheduledRunResult, ScheduledTask, ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission,
    ScheduledTaskQuietHours, ScheduledTaskSettings,
};

const TEST_CHECK_COOLDOWN_MS: i64 = 5_000;

/// Opt-in query options for Remote scheduled-task endpoints (`?includeTriggers=1`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AidenRemoteScheduleQueryOptions {
    pub include_triggers: bool,
}

const SCRIPT_CLAIM_TTL_MS: i64 = 10 * 60_000;
const MAX_SCRIPT_CLAIMS: usize = 4_096;
const ISO_EPOCH_MAX: i64 = 8_640_000_000_000_000;

/// Compute the optimistic-concurrency revision token for a scheduled task.
pub fn scheduled_task_revision(task: &ScheduledTask) -> String {
    let payload = json!({ "id": task.id, "updatedAt": task.updated_at });
    let digest = Sha256::digest(payload.to_string().as_bytes());
    format!("rev_{}", URL_SAFE_NO_PAD.encode(digest))
}

/// Compute a revision token for any serializable settings object.
pub fn scheduled_settings_revision<T: Serialize>(settings: &T) -> String {
    let json = serde_json::to_string(settings).unwrap_or_default();
    let digest = Sha256::digest(json.as_bytes());
    format!("rev_{}", URL_SAFE_NO_PAD.encode(digest))
}

/// Remote-visible subset of scheduled task settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteScheduledSettingsView {
    pub enabled: bool,
    pub default_mode: ScheduledTaskMode,
    pub default_permission: ScheduledTaskPermission,
    pub default_mcp_enabled: bool,
    pub default_notify: bool,
    pub default_timezone: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_hours: Option<ScheduledTaskQuietHours>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_notification_limit: Option<u32>,
}

impl From<&ScheduledTaskSettings> for RemoteScheduledSettingsView {
    fn from(value: &ScheduledTaskSettings) -> Self {
        Self {
            enabled: value.enabled,
            default_mode: value.default_mode,
            default_permission: value.default_permission,
            default_mcp_enabled: value.default_mcp_enabled,
            default_notify: value.default_notify,
            default_timezone: value.default_timezone.clone(),
            quiet_hours: value.quiet_hours.clone(),
            daily_notification_limit: value.daily_notification_limit,
        }
    }
}

/// Revision of the phone-visible scheduled task settings.
pub fn remote_scheduled_settings_revision(value: &ScheduledTaskSettings) -> String {
    scheduled_settings_revision(&RemoteScheduledSettingsView::from(value))
}

/// Revision of the keep-awake setting alone.
pub fn remote_keep_awake_revision(value: &ScheduledTaskSettings) -> String {
    format!("ka_{}", scheduled_settings_revision(&json!({ "keepAwakeWhileWorking": value.keep_awake_while_working })))
}

/// Keep-awake status payload for `GET|PATCH /server/keep-awake`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AidenRemoteKeepAwakeStatus {
    pub revision: String,
    pub supported: bool,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<bool>,
}

/// Remote projection of a scheduled task (never exposes fingerprints, chat ids, or host paths).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AidenRemoteScheduledTaskProjection {
    pub id: String,
    pub revision: String,
    pub name: String,
    pub enabled: bool,
    pub schedule: String,
    pub timezone: String,
    pub mode: ScheduledTaskMode,
    pub permission: ScheduledTaskPermission,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_server_ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    pub notify: bool,
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_result: Option<ScheduledRunResult>,
    pub created_at: String,
    pub updated_at: String,
    /// Emitted only when the caller opts in with `includeTriggers: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<ScheduledTaskTrigger>,
    /// Emitted only when the caller opts in with `includeTriggers: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_label: Option<String>,
    /// Emitted only when the caller opts in with `includeTriggers: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_at: Option<String>,
    /// Emitted only when the caller opts in with `includeTriggers: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// Emitted only when the caller opts in with `includeTriggers: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    /// Emitted only when the caller opts in with `includeTriggers: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precheck: Option<ScheduledTaskCodemodePrecheck>,
}

/// Remote projection of a single completed run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AidenRemoteRunProjection {
    pub id: String,
    pub task_id: String,
    pub status: String,
    pub started_at: String,
    pub finished_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

/// Remote notification feed entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AidenRemoteNotificationProjection {
    #[serde(flatten)]
    pub run: AidenRemoteRunProjection,
    pub task_name: String,
    pub notify: bool,
}

/// Accepted run response for `POST /scheduled-tasks/:id/run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AidenRemoteRunAccepted {
    pub task_id: String,
    pub run_id: String,
    pub status: String,
    pub accepted_at: String,
}

/// Error mapped to Remote HTTP status + error code.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct RemoteScheduleError {
    pub code: &'static str,
    pub message: String,
    pub status: u16,
    pub retryable: bool,
}

impl RemoteScheduleError {
    pub fn new(code: &'static str, message: impl Into<String>, status: u16) -> Self {
        Self { code, message: message.into(), status, retryable: false }
    }

    pub fn retryable(code: &'static str, message: impl Into<String>, status: u16) -> Self {
        Self { code, message: message.into(), status, retryable: true }
    }
}

/// Prepared script entry returned by the application port.
#[derive(Debug, Clone)]
pub struct PreparedScriptSelection {
    pub selection: String,
    pub label: String,
}

/// MCP server summary returned by the application port.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteMcpServerItem {
    pub id: String,
    pub name: String,
}

/// Revisioned settings bundle.
#[derive(Debug, Clone)]
pub struct RevisionedSettings {
    pub revision: String,
    pub value: ScheduledTaskSettings,
}

/// Resolved model pair from `AidenRemoteModelService`.
#[derive(Debug, Clone)]
pub struct ResolvedRemoteModel {
    pub provider_id: String,
    pub model_id: String,
}

/// Host application port backing [`AidenRemoteScheduleService`].
#[async_trait]
pub trait RemoteScheduleAppPort: Send + Sync {
    async fn list(&self) -> Result<Vec<ScheduledTask>, String>;
    async fn get(&self, id: &str) -> Result<ScheduledTask, String>;
    async fn save(&self, input: ScheduledTaskInput, expected_revision: Option<&str>) -> Result<ScheduledTask, String>;
    async fn remove(&self, id: &str, expected_revision: Option<&str>) -> Result<(), String>;
    async fn pause(&self, id: &str, expected_revision: Option<&str>) -> Result<ScheduledTask, String>;
    async fn resume(&self, id: &str, expected_revision: Option<&str>) -> Result<ScheduledTask, String>;
    async fn run_now(&self, id: &str, run_id: &str, expected_revision: Option<&str>) -> Result<(), String>;
    async fn runs(&self, id: &str) -> Result<Vec<ScheduledRun>, String>;
    fn preview(&self, cron: &str, timezone: &str, count: usize) -> Result<Vec<i64>, String>;
    async fn scripts(&self, workspace_id: Option<&str>) -> Result<Vec<String>, String>;
    async fn prepare_script(&self, script: &str, workspace_id: Option<&str>)
    -> Result<PreparedScriptSelection, String>;
    fn existing_script_selection(&self, task: &ScheduledTask) -> PreparedScriptSelection;
    async fn mcp_servers(&self) -> Result<Vec<RemoteMcpServerItem>, String>;
    async fn settings(&self) -> Result<RevisionedSettings, String>;
    async fn update_settings(
        &self,
        expected_revision: &str,
        patch: Map<String, Value>,
        keep_awake_revision: bool,
    ) -> Result<RevisionedSettings, String>;
    fn is_running(&self, id: &str) -> bool;
    async fn resolve_model(
        &self,
        provider_id: Option<&str>,
        model_id: Option<&str>,
    ) -> Result<ResolvedRemoteModel, String>;
    async fn test_codemode(&self, _input: AppTestCodemodeInput) -> Result<ScheduledTaskCodemodeTestResult, String> {
        Err("This endpoint is unavailable.".to_owned())
    }
    fn supports_test_check(&self) -> bool {
        false
    }
}

/// Optional keep-awake host controller hooks.
pub struct RemoteKeepAwakeHost {
    pub supported: bool,
    pub holding: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    pub apply: Option<Arc<dyn Fn(bool) + Send + Sync>>,
}

struct ScriptClaim {
    device_id: String,
    workspace_id: Option<String>,
    name: String,
    selection: Option<String>,
    expires_at: i64,
}

struct IdempotencyEntry {
    fingerprint: String,
    response: Value,
}

/// Full Remote schedules service (`GET/POST/PATCH/DELETE /scheduled-tasks`, runs, notifications,
/// scripts, mcp-servers, settings, keep-awake).
pub struct AidenRemoteScheduleService {
    app: Arc<dyn RemoteScheduleAppPort>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    keep_awake: Option<RemoteKeepAwakeHost>,
    script_claims: Mutex<HashMap<String, ScriptClaim>>,
    idempotency: Mutex<HashMap<String, IdempotencyEntry>>,
    active_test_checks: Mutex<HashSet<String>>,
    last_test_check_at: Mutex<HashMap<String, i64>>,
}

impl AidenRemoteScheduleService {
    pub fn new(
        app: Arc<dyn RemoteScheduleAppPort>,
        now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
        keep_awake: Option<RemoteKeepAwakeHost>,
    ) -> Self {
        let now = now.unwrap_or_else(|| {
            let clock = SystemClock::new();
            Arc::new(move || clock.now_ms())
        });
        Self {
            app,
            now,
            keep_awake,
            script_claims: Mutex::new(HashMap::new()),
            idempotency: Mutex::new(HashMap::new()),
            active_test_checks: Mutex::new(HashSet::new()),
            last_test_check_at: Mutex::new(HashMap::new()),
        }
    }

    pub fn supports_keep_awake(&self) -> bool {
        self.keep_awake.is_some()
    }

    async fn issue_script(
        &self,
        device_id: &str,
        workspace_id: Option<&str>,
        name: &str,
        selection: Option<String>,
    ) -> String {
        let mut claims = self.script_claims.lock().await;
        let now_ms = (self.now)();
        claims.retain(|_, c| c.expires_at > now_ms);
        if claims.len() >= MAX_SCRIPT_CLAIMS
            && let Some(oldest) = claims.keys().next().cloned()
        {
            claims.remove(&oldest);
        }
        let mut bytes = [0u8; 32];
        if getrandom::fill(&mut bytes).is_err() {
            bytes[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        }
        let token = format!("script_{}", URL_SAFE_NO_PAD.encode(bytes));
        let digest = URL_SAFE_NO_PAD.encode(Sha256::digest(token.as_bytes()));
        claims.insert(
            digest,
            ScriptClaim {
                device_id: device_id.to_owned(),
                workspace_id: workspace_id.map(str::to_owned),
                name: name.to_owned(),
                selection,
                expires_at: now_ms + SCRIPT_CLAIM_TTL_MS,
            },
        );
        token
    }

    async fn consume_script(
        &self,
        device_id: &str,
        workspace_id: Option<&str>,
        token: &str,
    ) -> Result<(String, Option<String>), RemoteScheduleError> {
        static RE: OnceLock<Regex> = OnceLock::new();
        let re = RE.get_or_init(|| {
            #[allow(clippy::expect_used, reason = "compile-time constant regex")]
            Regex::new(r"^script_[A-Za-z0-9_-]{43}$").expect("valid script id regex")
        });
        let mut claims = self.script_claims.lock().await;
        let now_ms = (self.now)();
        claims.retain(|_, c| c.expires_at > now_ms);
        if !re.is_match(token) {
            return Err(RemoteScheduleError::new("handle_invalid", "This script selection is invalid.", 400));
        }
        let digest = URL_SAFE_NO_PAD.encode(Sha256::digest(token.as_bytes()));
        let Some(claim) = claims.get(&digest) else {
            return Err(RemoteScheduleError::new(
                "handle_expired",
                "This script selection expired. Refresh the inventory.",
                410,
            ));
        };
        if claim.device_id != device_id {
            return Err(RemoteScheduleError::new(
                "handle_wrong_device",
                "This script selection belongs to another device.",
                403,
            ));
        }
        if claim.workspace_id.as_deref() != workspace_id {
            return Err(RemoteScheduleError::new(
                "operation_stale",
                "This script selection belongs to another workspace.",
                409,
            ));
        }
        Ok((claim.name.clone(), claim.selection.clone()))
    }

    async fn project(
        &self,
        device_id: &str,
        task: &ScheduledTask,
        include_triggers: bool,
    ) -> AidenRemoteScheduledTaskProjection {
        let script_id = match &task.script {
            Some(script) => {
                let sel = self.app.existing_script_selection(task);
                Some(self.issue_script(device_id, task.workspace_id.as_deref(), script, Some(sel.selection)).await)
            }
            None => None,
        };
        let (trigger, trigger_label, run_at, expires_at, completed_at, precheck) = if include_triggers {
            (
                task.trigger.as_ref().map(project_trigger),
                task.trigger.as_ref().map(format_scheduled_task_trigger_label),
                task.run_at.and_then(iso_ms),
                task.expires_at.and_then(iso_ms),
                task.completed_at.and_then(iso_ms),
                task.precheck.as_ref().map(project_precheck),
            )
        } else {
            (None, None, None, None, None, None)
        };
        AidenRemoteScheduledTaskProjection {
            id: task.id.clone(),
            revision: scheduled_task_revision(task),
            name: task.name.chars().take(120).collect(),
            enabled: task.enabled,
            schedule: task.cron.clone(),
            timezone: task.timezone.clone(),
            mode: task.mode,
            permission: task.permission,
            workspace_id: task.workspace_id.clone(),
            provider_id: task.provider_id.clone(),
            model_id: task.model.clone(),
            mcp_server_ids: task.mcp_server_ids.clone(),
            script_id,
            prompt: task.prompt.clone(),
            notify: task.notify,
            running: self.app.is_running(&task.id),
            next_run_at: task.next_run_at.and_then(iso_ms),
            last_run_at: task.last_run_at.and_then(iso_ms),
            last_result: task.last_result,
            created_at: iso_ms(task.created_at).unwrap_or_default(),
            updated_at: iso_ms(task.updated_at).unwrap_or_default(),
            trigger,
            trigger_label,
            run_at,
            expires_at,
            completed_at,
            precheck,
        }
    }

    async fn resolve_task(&self, id: &str, include_triggers: bool) -> Result<ScheduledTask, RemoteScheduleError> {
        let task = self.app.get(id).await.map_err(map_app_error)?;
        if !include_triggers && (task.trigger.is_some() || task.run_at.is_some()) {
            return Err(RemoteScheduleError::new("not_found", "This scheduled task no longer exists.", 404));
        }
        Ok(task)
    }

    async fn parse_mutation(&self, device_id: &str, value: &Value) -> Result<ScheduledTaskInput, RemoteScheduleError> {
        let Some(record) = value.as_object() else {
            return Err(RemoteScheduleError::new(
                "permission_confirmation_required",
                "Creating or editing unattended work requires final foreground review.",
                409,
            ));
        };
        const REQUIRED: &[&str] = &["name", "schedule", "timezone", "mode", "permission", "confirmedForeground"];
        const OPTIONAL: &[&str] =
            &["workspaceId", "providerId", "modelId", "mcpServerIds", "scriptId", "prompt", "notify"];
        let has_req = REQUIRED.iter().all(|k| record.contains_key(*k));
        let all_known = record.keys().all(|k| REQUIRED.contains(&k.as_str()) || OPTIONAL.contains(&k.as_str()));
        let confirmed = record.get("confirmedForeground").and_then(Value::as_bool) == Some(true);
        let name = record.get("name").and_then(Value::as_str).filter(|s| bounded_str(s, 120));
        let schedule = record.get("schedule").and_then(Value::as_str).filter(|s| bounded_str(s, 500));
        let timezone = record.get("timezone").and_then(Value::as_str).filter(|s| bounded_str(s, 120));
        let mode = record.get("mode").and_then(Value::as_str).and_then(ScheduledTaskMode::parse);
        let permission = record.get("permission").and_then(Value::as_str).and_then(ScheduledTaskPermission::parse);
        let ws_ok = match record.get("workspaceId") {
            None => true,
            Some(v) => v.as_str().is_some_and(|s| bounded_str(s, 128)),
        };
        let notify_ok = match record.get("notify") {
            None => true,
            Some(v) => v.is_boolean(),
        };
        if !has_req
            || !all_known
            || !confirmed
            || name.is_none()
            || schedule.is_none()
            || timezone.is_none()
            || mode.is_none()
            || permission.is_none()
            || !ws_ok
            || !notify_ok
        {
            return Err(RemoteScheduleError::new(
                "permission_confirmation_required",
                "Creating or editing unattended work requires final foreground review.",
                409,
            ));
        }
        let name = name.unwrap_or_default().trim().to_owned();
        let schedule = schedule.unwrap_or_default().trim().to_owned();
        let timezone = timezone.unwrap_or_default().trim().to_owned();
        let mode = mode.unwrap_or(ScheduledTaskMode::Llm);
        let permission = permission.unwrap_or(ScheduledTaskPermission::ReadOnly);
        let workspace_id = record.get("workspaceId").and_then(Value::as_str).map(str::to_owned);
        let notify = record.get("notify").and_then(Value::as_bool);

        let mcp_server_ids = match record.get("mcpServerIds") {
            None => None,
            Some(Value::Array(arr)) if arr.len() <= 64 => {
                let mut seen = HashSet::new();
                let mut ids = Vec::with_capacity(arr.len());
                for item in arr {
                    let Some(s) = item.as_str().filter(|s| bounded_str(s, 256)) else {
                        return Err(RemoteScheduleError::new(
                            "invalid_request",
                            "The selected MCP scope is invalid.",
                            400,
                        ));
                    };
                    if !seen.insert(s.to_owned()) {
                        return Err(RemoteScheduleError::new(
                            "invalid_request",
                            "The selected MCP scope is invalid.",
                            400,
                        ));
                    }
                    ids.push(s.to_owned());
                }
                Some(ids)
            }
            Some(_) => {
                return Err(RemoteScheduleError::new("invalid_request", "The selected MCP scope is invalid.", 400));
            }
        };

        if mode == ScheduledTaskMode::Llm {
            let Some(prompt) = record.get("prompt").and_then(Value::as_str).filter(|s| bounded_str(s, 32 * 1_024))
            else {
                return Err(RemoteScheduleError::new(
                    "invalid_request",
                    "Ask Aiden tasks require a bounded prompt.",
                    400,
                ));
            };
            let resolved = self
                .app
                .resolve_model(
                    record.get("providerId").and_then(Value::as_str),
                    record.get("modelId").and_then(Value::as_str),
                )
                .await
                .map_err(map_app_error)?;
            return Ok(ScheduledTaskInput {
                name,
                mode: Some(ScheduledTaskMode::Llm),
                cron: schedule,
                timezone: Some(timezone),
                permission: Some(permission),
                prompt: Some(prompt.to_owned()),
                provider_id: Some(resolved.provider_id),
                model: Some(resolved.model_id),
                workspace_id,
                mcp_server_ids,
                notify,
                ..Default::default()
            });
        }

        let Some(script_id) = record.get("scriptId").and_then(Value::as_str) else {
            return Err(RemoteScheduleError::new(
                "invalid_request",
                "Script tasks require Full permission and a current script selection.",
                400,
            ));
        };
        if permission != ScheduledTaskPermission::Full {
            return Err(RemoteScheduleError::new(
                "invalid_request",
                "Script tasks require Full permission and a current script selection.",
                400,
            ));
        }
        let (script, script_selection) = self.consume_script(device_id, workspace_id.as_deref(), script_id).await?;
        Ok(ScheduledTaskInput {
            name,
            mode: Some(ScheduledTaskMode::Script),
            cron: schedule,
            timezone: Some(timezone),
            permission: Some(ScheduledTaskPermission::Full),
            script: Some(script),
            script_selection,
            workspace_id,
            notify,
            ..Default::default()
        })
    }

    async fn check_idempotency(
        &self,
        scope_key: &str,
        key: &str,
        fingerprint_input: &Value,
    ) -> Result<Option<Value>, RemoteScheduleError> {
        if !valid_idempotency_key(key) {
            return Err(RemoteScheduleError::new("invalid_request", "Idempotency-Key is invalid.", 400));
        }
        let fp = URL_SAFE_NO_PAD.encode(Sha256::digest(fingerprint_input.to_string().as_bytes()));
        let guard = self.idempotency.lock().await;
        if let Some(entry) = guard.get(scope_key) {
            if entry.fingerprint != fp {
                return Err(RemoteScheduleError::new(
                    "idempotency_conflict",
                    "This scheduled-task request reused an idempotency key for a different operation.",
                    409,
                ));
            }
            return Ok(Some(entry.response.clone()));
        }
        Ok(None)
    }

    async fn record_idempotency(&self, scope_key: String, fingerprint_input: &Value, response: Value) {
        let fp = URL_SAFE_NO_PAD.encode(Sha256::digest(fingerprint_input.to_string().as_bytes()));
        self.idempotency.lock().await.insert(scope_key, IdempotencyEntry { fingerprint: fp, response });
    }

    pub async fn list(&self, device_id: &str) -> Result<Vec<AidenRemoteScheduledTaskProjection>, RemoteScheduleError> {
        self.list_with_options(device_id, AidenRemoteScheduleQueryOptions::default()).await
    }

    pub async fn list_with_options(
        &self,
        device_id: &str,
        options: AidenRemoteScheduleQueryOptions,
    ) -> Result<Vec<AidenRemoteScheduledTaskProjection>, RemoteScheduleError> {
        let tasks = self.app.list().await.map_err(map_app_error)?;
        let mut out = Vec::new();
        for task in tasks {
            if options.include_triggers || (task.trigger.is_none() && task.run_at.is_none()) {
                out.push(self.project(device_id, &task, options.include_triggers).await);
            }
        }
        Ok(out)
    }

    pub async fn get(
        &self,
        device_id: &str,
        task_id: &str,
    ) -> Result<AidenRemoteScheduledTaskProjection, RemoteScheduleError> {
        self.get_with_options(device_id, task_id, AidenRemoteScheduleQueryOptions::default()).await
    }

    pub async fn get_with_options(
        &self,
        device_id: &str,
        task_id: &str,
        options: AidenRemoteScheduleQueryOptions,
    ) -> Result<AidenRemoteScheduledTaskProjection, RemoteScheduleError> {
        let id = safe_task_id(task_id)?;
        let task = self.resolve_task(id, options.include_triggers).await?;
        Ok(self.project(device_id, &task, options.include_triggers).await)
    }

    pub async fn create(
        &self,
        device_id: &str,
        key: &str,
        value: &Value,
    ) -> Result<AidenRemoteScheduledTaskProjection, RemoteScheduleError> {
        let input = self.parse_mutation(device_id, value).await?;
        let scope_key = format!("{device_id}:POST /scheduled-tasks:{key}");
        if let Some(cached) = self.check_idempotency(&scope_key, key, value).await?
            && let Ok(proj) = serde_json::from_value(cached)
        {
            return Ok(proj);
        }
        let saved = self.app.save(input, None).await.map_err(map_app_error)?;
        let proj = self.project(device_id, &saved, false).await;
        if let Ok(val) = serde_json::to_value(&proj) {
            self.record_idempotency(scope_key, value, val).await;
        }
        Ok(proj)
    }

    pub async fn update(
        &self,
        device_id: &str,
        task_id: &str,
        revision: &str,
        value: &Value,
    ) -> Result<AidenRemoteScheduledTaskProjection, RemoteScheduleError> {
        let id = safe_task_id(task_id)?;
        let mut input = self.parse_mutation(device_id, value).await?;
        input.id = Some(id.to_owned());
        self.resolve_task(id, false).await?;
        let saved = self.app.save(input, Some(revision)).await.map_err(map_app_error)?;
        Ok(self.project(device_id, &saved, false).await)
    }

    pub async fn remove(&self, task_id: &str, revision: &str) -> Result<(), RemoteScheduleError> {
        self.remove_with_options(task_id, revision, AidenRemoteScheduleQueryOptions::default()).await
    }

    pub async fn remove_with_options(
        &self,
        task_id: &str,
        revision: &str,
        options: AidenRemoteScheduleQueryOptions,
    ) -> Result<(), RemoteScheduleError> {
        let id = safe_task_id(task_id)?;
        self.resolve_task(id, options.include_triggers).await?;
        self.app.remove(id, Some(revision)).await.map_err(map_app_error)
    }

    pub async fn pause(
        &self,
        device_id: &str,
        task_id: &str,
        revision: &str,
        key: &str,
    ) -> Result<AidenRemoteScheduledTaskProjection, RemoteScheduleError> {
        self.pause_with_options(device_id, task_id, revision, key, AidenRemoteScheduleQueryOptions::default()).await
    }

    pub async fn pause_with_options(
        &self,
        device_id: &str,
        task_id: &str,
        revision: &str,
        key: &str,
        options: AidenRemoteScheduleQueryOptions,
    ) -> Result<AidenRemoteScheduledTaskProjection, RemoteScheduleError> {
        let id = safe_task_id(task_id)?;
        self.resolve_task(id, options.include_triggers).await?;
        let scope_key = format!("{device_id}:POST /scheduled-tasks/{id}/pause:{key}");
        let fp = if options.include_triggers {
            json!({ "revision": revision, "includeTriggers": true })
        } else {
            json!({ "revision": revision })
        };
        if let Some(cached) = self.check_idempotency(&scope_key, key, &fp).await?
            && let Ok(proj) = serde_json::from_value(cached)
        {
            return Ok(proj);
        }
        let saved = self.app.pause(id, Some(revision)).await.map_err(map_app_error)?;
        let proj = self.project(device_id, &saved, options.include_triggers).await;
        if let Ok(val) = serde_json::to_value(&proj) {
            self.record_idempotency(scope_key, &fp, val).await;
        }
        Ok(proj)
    }

    pub async fn resume(
        &self,
        device_id: &str,
        task_id: &str,
        revision: &str,
        key: &str,
    ) -> Result<AidenRemoteScheduledTaskProjection, RemoteScheduleError> {
        self.resume_with_options(device_id, task_id, revision, key, AidenRemoteScheduleQueryOptions::default()).await
    }

    pub async fn resume_with_options(
        &self,
        device_id: &str,
        task_id: &str,
        revision: &str,
        key: &str,
        options: AidenRemoteScheduleQueryOptions,
    ) -> Result<AidenRemoteScheduledTaskProjection, RemoteScheduleError> {
        let id = safe_task_id(task_id)?;
        self.resolve_task(id, options.include_triggers).await?;
        let scope_key = format!("{device_id}:POST /scheduled-tasks/{id}/resume:{key}");
        let fp = if options.include_triggers {
            json!({ "revision": revision, "includeTriggers": true })
        } else {
            json!({ "revision": revision })
        };
        if let Some(cached) = self.check_idempotency(&scope_key, key, &fp).await?
            && let Ok(proj) = serde_json::from_value(cached)
        {
            return Ok(proj);
        }
        let saved = self.app.resume(id, Some(revision)).await.map_err(map_app_error)?;
        let proj = self.project(device_id, &saved, options.include_triggers).await;
        if let Ok(val) = serde_json::to_value(&proj) {
            self.record_idempotency(scope_key, &fp, val).await;
        }
        Ok(proj)
    }

    pub async fn run(
        &self,
        device_id: &str,
        task_id: &str,
        revision: &str,
        key: &str,
    ) -> Result<AidenRemoteRunAccepted, RemoteScheduleError> {
        self.run_with_options(device_id, task_id, revision, key, AidenRemoteScheduleQueryOptions::default()).await
    }

    pub async fn run_with_options(
        &self,
        device_id: &str,
        task_id: &str,
        revision: &str,
        key: &str,
        options: AidenRemoteScheduleQueryOptions,
    ) -> Result<AidenRemoteRunAccepted, RemoteScheduleError> {
        let id = safe_task_id(task_id)?;
        self.resolve_task(id, options.include_triggers).await?;
        let scope_key = format!("{device_id}:POST /scheduled-tasks/{id}/run:{key}");
        let fp = if options.include_triggers {
            json!({ "revision": revision, "includeTriggers": true })
        } else {
            json!({ "revision": revision })
        };
        if let Some(cached) = self.check_idempotency(&scope_key, key, &fp).await?
            && let Ok(acc) = serde_json::from_value(cached)
        {
            return Ok(acc);
        }
        let mut bytes = [0u8; 24];
        if getrandom::fill(&mut bytes).is_err() {
            bytes[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        }
        let run_id = format!("run_{}", URL_SAFE_NO_PAD.encode(bytes));
        self.app.run_now(id, &run_id, Some(revision)).await.map_err(map_app_error)?;
        let accepted = AidenRemoteRunAccepted {
            task_id: id.to_owned(),
            run_id,
            status: "accepted".to_owned(),
            accepted_at: iso_ms((self.now)()).unwrap_or_default(),
        };
        if let Ok(val) = serde_json::to_value(&accepted) {
            self.record_idempotency(scope_key, &fp, val).await;
        }
        Ok(accepted)
    }

    /// `POST /scheduled-tasks/{taskId}/test-check`: dry-run the task's codemode check, MCP filter,
    /// or cron precheck with 5 s cooldown, single in-flight per task, and redacted output.
    pub async fn test_check(
        &self,
        _device_id: &str,
        task_id: &str,
    ) -> Result<ScheduledTaskCodemodeTestResult, RemoteScheduleError> {
        if !self.app.supports_test_check() {
            return Err(RemoteScheduleError::new("not_found", "This endpoint is unavailable.", 404));
        }
        let id = safe_task_id(task_id)?;
        let now = (self.now)();
        {
            let mut active = self.active_test_checks.lock().await;
            if active.contains(id) {
                return Err(RemoteScheduleError::retryable(
                    "operation_in_progress",
                    "A test check for this scheduled task is already running.",
                    409,
                ));
            }
            let mut last = self.last_test_check_at.lock().await;
            if let Some(&prev) = last.get(id)
                && now.saturating_sub(prev) < TEST_CHECK_COOLDOWN_MS
            {
                return Err(RemoteScheduleError::retryable(
                    "rate_limited",
                    "Wait a few seconds before testing this scheduled task again.",
                    429,
                ));
            }
            active.insert(id.to_owned());
            last.insert(id.to_owned(), now);
        }

        let outcome = async {
            let task = self.app.get(id).await.map_err(map_app_error)?;
            assert_assistant_schedule_execution_boundary(&ScheduledTaskExecutionBoundary {
                execution_profile: task.execution_profile.as_deref(),
                mode: task.mode,
                permission: task.permission,
                script: task.script.as_deref(),
                workspace_id: task.workspace_id.as_deref(),
                mcp_server_ids: task.mcp_server_ids.as_deref(),
                mcp_server_bindings: task.mcp_server_bindings.as_deref(),
                provider_id: task.provider_id.as_deref(),
                model: task.model.as_deref(),
                provider_fingerprint: task.provider_fingerprint.as_deref(),
                web_search_enabled: task.web_search_enabled,
            })
            .map_err(map_app_error)?;

            let (code, args) = match (&task.trigger, &task.precheck) {
                (
                    Some(ScheduledTaskTrigger::Watch {
                        source: ScheduledTaskWatchSource::Codemode { code, args }, ..
                    }),
                    _,
                ) => (code.clone(), args.clone()),
                (Some(ScheduledTaskTrigger::McpEvent { code: Some(code), args, .. }), _) => {
                    (code.clone(), args.clone().map(Value::Object))
                }
                (_, Some(pre)) => (pre.code.clone(), pre.args.clone()),
                _ => {
                    return Err(RemoteScheduleError::new(
                        "invalid_request",
                        "This scheduled task does not have a codemode check or pre-check.",
                        400,
                    ));
                }
            };

            let result = self
                .app
                .test_codemode(AppTestCodemodeInput {
                    code,
                    args,
                    state: None,
                    event: None,
                    workspace_id: task.workspace_id.clone(),
                    mcp_server_ids: task.mcp_server_ids.clone(),
                    mcp_server_bindings: task.mcp_server_bindings.clone(),
                    permission: task.permission,
                })
                .await
                .map_err(map_app_error)?;
            Ok(ScheduledTaskCodemodeTestResult {
                ok: result.ok,
                would_wake: result.would_wake,
                wake_prompt: result.wake_prompt.map(|s| redact_remote_summary(&s, 24_000)),
                wake_summary: result.wake_summary.map(|s| redact_remote_summary(&s, 500)),
                next_state: result.next_state.as_ref().map(redact_json_value),
                done: result.done,
                logs: result.logs.into_iter().take(100).map(|l| redact_remote_summary(&l, 2_000)).collect(),
                tool_calls: result.tool_calls,
                approved_tools: result.approved_tools,
                digest: result.digest,
                duration_ms: result.duration_ms,
                error: result.error.map(|s| redact_remote_summary(&s, 2_000)),
            })
        }
        .await;

        self.active_test_checks.lock().await.remove(id);
        outcome
    }

    pub async fn runs(&self, task_id: &str) -> Result<Vec<AidenRemoteRunProjection>, RemoteScheduleError> {
        self.runs_with_options(task_id, AidenRemoteScheduleQueryOptions::default()).await
    }

    pub async fn runs_with_options(
        &self,
        task_id: &str,
        options: AidenRemoteScheduleQueryOptions,
    ) -> Result<Vec<AidenRemoteRunProjection>, RemoteScheduleError> {
        let id = safe_task_id(task_id)?;
        self.resolve_task(id, options.include_triggers).await?;
        let stored = self.app.runs(id).await.map_err(map_app_error)?;
        let valid: Vec<&ScheduledRun> = stored.iter().filter(|r| is_well_formed_run(r)).collect();
        let per_run = (200_000 / valid.len().max(1)).clamp(500, 20_000);
        Ok(valid.into_iter().map(|r| map_run(r, per_run)).collect())
    }

    pub async fn notifications(
        &self,
        since: Option<i64>,
    ) -> Result<(Vec<AidenRemoteNotificationProjection>, i64), RemoteScheduleError> {
        let tasks = self.app.list().await.map_err(map_app_error)?;
        let mut items: Vec<(i64, AidenRemoteNotificationProjection)> = Vec::new();
        for task in tasks {
            if task.trigger.is_some() {
                continue;
            }
            let task_name: String = task.name.chars().take(120).collect();
            let Ok(runs) = self.app.runs(&task.id).await else {
                continue;
            };
            for run in runs {
                if since.is_some_and(|s| run.finished_at < s) {
                    continue;
                }
                if matches!(run.result, ScheduledRunResult::Silent | ScheduledRunResult::Skipped) {
                    continue;
                }
                if !is_well_formed_run(&run) {
                    continue;
                }
                items.push((
                    run.finished_at,
                    AidenRemoteNotificationProjection {
                        run: map_run(&run, 2_000),
                        task_name: task_name.clone(),
                        notify: task.notify,
                    },
                ));
            }
        }
        items.sort_by_key(|(ts, _)| *ts);
        let mut out: Vec<AidenRemoteNotificationProjection> = items.into_iter().take(100).map(|(_, n)| n).collect();
        out.reverse();
        Ok((out, (self.now)()))
    }

    pub fn preview(&self, value: &Value) -> Result<Vec<String>, RemoteScheduleError> {
        let Some(record) = value.as_object() else {
            return Err(RemoteScheduleError::new("invalid_request", "The schedule preview request is invalid.", 400));
        };
        let keys_ok = record.contains_key("cron")
            && record.contains_key("timezone")
            && record.keys().all(|k| matches!(k.as_str(), "cron" | "timezone" | "count"));
        let cron = record.get("cron").and_then(Value::as_str).filter(|s| bounded_str(s, 500));
        let tz = record.get("timezone").and_then(Value::as_str).filter(|s| bounded_str(s, 120));
        let count = match record.get("count") {
            None => Some(3usize),
            Some(v) => v.as_u64().and_then(|n| (1..=20).contains(&n).then_some(n as usize)),
        };
        if !keys_ok || cron.is_none() || tz.is_none() || count.is_none() {
            return Err(RemoteScheduleError::new("invalid_request", "The schedule preview request is invalid.", 400));
        }
        let dates = self
            .app
            .preview(cron.unwrap_or_default(), tz.unwrap_or_default(), count.unwrap_or(3))
            .map_err(map_app_error)?;
        Ok(dates.into_iter().filter_map(iso_ms).collect())
    }

    pub async fn scripts(
        &self,
        device_id: &str,
        workspace_id: Option<&str>,
    ) -> Result<Vec<RemoteMcpServerItem>, RemoteScheduleError> {
        let names = self.app.scripts(workspace_id).await.map_err(map_app_error)?;
        let mut out = Vec::new();
        for name in names {
            if validate_script_name(&name).is_err() {
                continue;
            }
            if let Ok(selected) = self.app.prepare_script(&name, workspace_id).await {
                let id = self.issue_script(device_id, workspace_id, &name, Some(selected.selection)).await;
                out.push(RemoteMcpServerItem { id, name: selected.label });
            }
        }
        Ok(out)
    }

    pub async fn mcp_servers(&self) -> Result<Vec<RemoteMcpServerItem>, RemoteScheduleError> {
        let servers = self.app.mcp_servers().await.map_err(map_app_error)?;
        let mut out = Vec::new();
        for s in servers.into_iter().take(4_000) {
            if !bounded_str(&s.id, 256) || !bounded_str(&s.name, 256) {
                return Err(RemoteScheduleError::new(
                    "internal_error",
                    "MCP inventory contains an invalid entry.",
                    500,
                ));
            }
            out.push(s);
        }
        Ok(out)
    }

    pub async fn settings(&self) -> Result<(String, RemoteScheduledSettingsView), RemoteScheduleError> {
        let current = self.app.settings().await.map_err(map_app_error)?;
        Ok((remote_scheduled_settings_revision(&current.value), RemoteScheduledSettingsView::from(&current.value)))
    }

    pub async fn keep_awake(&self) -> Result<AidenRemoteKeepAwakeStatus, RemoteScheduleError> {
        let Some(ka) = &self.keep_awake else {
            return Err(RemoteScheduleError::new("not_found", "This endpoint is unavailable.", 404));
        };
        let current = self.app.settings().await.map_err(map_app_error)?;
        Ok(keep_awake_view(&current.value, ka))
    }

    pub async fn update_keep_awake(
        &self,
        revision: &str,
        value: &Value,
    ) -> Result<AidenRemoteKeepAwakeStatus, RemoteScheduleError> {
        let Some(ka) = &self.keep_awake else {
            return Err(RemoteScheduleError::new("not_found", "This endpoint is unavailable.", 404));
        };
        let Some(record) = value.as_object() else {
            return Err(RemoteScheduleError::new(
                "permission_confirmation_required",
                "Keep-awake requires explicit foreground confirmation.",
                409,
            ));
        };
        if record.get("confirmedForeground").and_then(Value::as_bool) != Some(true)
            || !record.keys().all(|k| matches!(k.as_str(), "confirmedForeground" | "enabled"))
        {
            return Err(RemoteScheduleError::new(
                "permission_confirmation_required",
                "Keep-awake requires explicit foreground confirmation.",
                409,
            ));
        }
        let Some(enabled) = record.get("enabled").and_then(Value::as_bool) else {
            return Err(RemoteScheduleError::new("invalid_request", "Keep-awake must be turned on or off.", 400));
        };
        if !ka.supported {
            return Err(RemoteScheduleError::new("invalid_request", "This computer can't keep itself awake.", 400));
        }
        let mut patch = Map::new();
        patch.insert("keepAwakeWhileWorking".to_owned(), Value::Bool(enabled));
        let saved = self.app.update_settings(revision, patch, true).await.map_err(map_app_error)?;
        if let Some(apply) = &ka.apply {
            apply(saved.value.keep_awake_while_working);
        }
        Ok(keep_awake_view(&saved.value, ka))
    }

    pub async fn update_settings(
        &self,
        revision: &str,
        value: &Value,
    ) -> Result<(String, RemoteScheduledSettingsView), RemoteScheduleError> {
        let Some(record) = value.as_object() else {
            return Err(RemoteScheduleError::new(
                "permission_confirmation_required",
                "Scheduled-task settings require explicit foreground confirmation.",
                409,
            ));
        };
        const OPT: &[&str] = &[
            "enabled",
            "defaultMode",
            "defaultPermission",
            "defaultMcpEnabled",
            "defaultNotify",
            "defaultTimezone",
            "quietHours",
            "dailyNotificationLimit",
        ];
        if record.get("confirmedForeground").and_then(Value::as_bool) != Some(true)
            || record.len() < 2
            || !record.keys().all(|k| k == "confirmedForeground" || OPT.contains(&k.as_str()))
        {
            return Err(RemoteScheduleError::new(
                "permission_confirmation_required",
                "Scheduled-task settings require explicit foreground confirmation.",
                409,
            ));
        }
        let valid = record.get("enabled").is_none_or(Value::is_boolean)
            && record.get("defaultMode").is_none_or(|v| matches!(v.as_str(), Some("llm" | "script")))
            && record.get("defaultPermission").is_none_or(|v| matches!(v.as_str(), Some("read-only" | "full")))
            && record.get("defaultMcpEnabled").is_none_or(Value::is_boolean)
            && record.get("defaultNotify").is_none_or(Value::is_boolean)
            && record.get("defaultTimezone").is_none_or(|v| v.as_str().is_some_and(|s| bounded_str(s, 120)))
            && record.get("quietHours").is_none_or(|v| parse_scheduled_quiet_hours(v).is_ok())
            && record.get("dailyNotificationLimit").is_none_or(|v| parse_scheduled_daily_notification_limit(v).is_ok());
        if !valid {
            return Err(RemoteScheduleError::new(
                "invalid_request",
                "One or more scheduled-task settings are invalid.",
                400,
            ));
        }
        let mut patch = record.clone();
        patch.remove("confirmedForeground");
        let saved = self.app.update_settings(revision, patch, false).await.map_err(map_app_error)?;
        Ok((remote_scheduled_settings_revision(&saved.value), RemoteScheduledSettingsView::from(&saved.value)))
    }
}

fn project_trigger(trigger: &ScheduledTaskTrigger) -> ScheduledTaskTrigger {
    match trigger {
        ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Codemode { code, args },
            every_minutes,
            every_seconds,
            ..
        } => ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Codemode {
                code: redact_remote_summary(code, 32_000),
                args: args.as_ref().map(redact_json_value),
            },
            every_minutes: *every_minutes,
            every_seconds: *every_seconds,
            agent_proposed: None,
        },
        ScheduledTaskTrigger::McpEvent { server_id, event, resource_uri, args, code } => {
            ScheduledTaskTrigger::McpEvent {
                server_id: server_id.clone(),
                event: event.clone(),
                resource_uri: resource_uri.as_deref().map(|u| redact_remote_summary(u, 500)),
                args: args.as_ref().and_then(|m| redact_json_value(&Value::Object(m.clone())).as_object().cloned()),
                code: code.as_deref().map(|c| redact_remote_summary(c, 32_000)),
            }
        }
        other => other.clone(),
    }
}

fn project_precheck(precheck: &ScheduledTaskCodemodePrecheck) -> ScheduledTaskCodemodePrecheck {
    ScheduledTaskCodemodePrecheck {
        code: redact_remote_summary(&precheck.code, 32_000),
        args: precheck.args.as_ref().map(redact_json_value),
    }
}

/// `redactJsonValue`: bounded in text, items and depth. Unlike main it also hides what a
/// credential name owns, which no pattern can see once the name is cut off.
fn redact_json_value(value: &Value) -> Value {
    fn walk(value: &Value, depth: usize) -> Value {
        if depth > 8 {
            return Value::String("[truncated]".to_owned());
        }
        match value {
            Value::String(s) => Value::String(redact_remote_summary(s, 4_000)),
            Value::Array(items) => Value::Array(items.iter().take(200).map(|item| walk(item, depth + 1)).collect()),
            Value::Object(map) => Value::Object(
                map.iter()
                    .take(200)
                    .map(|(name, item)| {
                        let shown = if !item.is_null() && names_secret(name) {
                            Value::String("[redacted]".to_owned())
                        } else {
                            walk(item, depth + 1)
                        };
                        (name.clone(), shown)
                    })
                    .collect(),
            ),
            other => other.clone(),
        }
    }
    walk(value, 0)
}

/// Whether a JSON name owns a credential: a name a webhook withholds, or one the text rules mask
/// (`db_password`, `botToken`).
fn names_secret(name: &str) -> bool {
    crate::link_trigger::secret_key_regex().is_match(name) || aiden_shared::credential_names::is_credential_name(name)
}

fn keep_awake_view(value: &ScheduledTaskSettings, ka: &RemoteKeepAwakeHost) -> AidenRemoteKeepAwakeStatus {
    AidenRemoteKeepAwakeStatus {
        revision: remote_keep_awake_revision(value),
        supported: ka.supported,
        enabled: ka.supported && value.keep_awake_while_working,
        active: if ka.supported { ka.holding.as_ref().map(|f| f()) } else { None },
    }
}

fn bounded_str(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.chars().count() <= max
}

fn valid_idempotency_key(key: &str) -> bool {
    (16..=128).contains(&key.len()) && key.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

fn safe_task_id(value: &str) -> Result<&str, RemoteScheduleError> {
    let ok = (1..=160).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'));
    if !ok {
        return Err(RemoteScheduleError::new("invalid_request", "The scheduled-task identifier is invalid.", 400));
    }
    Ok(value)
}

fn iso_ms(ms: i64) -> Option<String> {
    if ms.abs() > ISO_EPOCH_MAX {
        return None;
    }
    let secs = ms.div_euclid(1_000);
    let rem = ms.rem_euclid(1_000) as u32;
    let dt = OffsetDateTime::from_unix_timestamp(secs).ok()?;
    Some(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        dt.year(),
        dt.month() as u8,
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second(),
        rem
    ))
}

fn is_well_formed_run(run: &ScheduledRun) -> bool {
    run.started_at.abs() <= ISO_EPOCH_MAX && run.finished_at.abs() <= ISO_EPOCH_MAX && run.finished_at >= run.started_at
}

/// Redact local filesystem paths and credential-like tokens from Remote run summaries.
pub fn redact_remote_summary(value: &str, limit: usize) -> String {
    static UNIX_PATH: OnceLock<Regex> = OnceLock::new();
    static WIN_PATH: OnceLock<Regex> = OnceLock::new();
    static FILE_URL: OnceLock<Regex> = OnceLock::new();
    static CRED: OnceLock<Regex> = OnceLock::new();

    let u = UNIX_PATH.get_or_init(|| {
        #[allow(clippy::expect_used, reason = "compile-time constant regex")]
        Regex::new(r#"/(?:Users|home|private|var|opt|srv|mnt)/[^\s"'`]+"#).expect("valid regex")
    });
    let w = WIN_PATH.get_or_init(|| {
        #[allow(clippy::expect_used, reason = "compile-time constant regex")]
        Regex::new(r#"(?-u:\b)[A-Za-z]:\\Users\\[^\s"'`]+"#).expect("valid regex")
    });
    let f = FILE_URL.get_or_init(|| {
        #[allow(clippy::expect_used, reason = "compile-time constant regex")]
        Regex::new(r#"file://[^\s"'`]+"#).expect("valid regex")
    });
    let c = CRED.get_or_init(|| {
        #[allow(clippy::expect_used, reason = "compile-time constant regex")]
        Regex::new(
            // JavaScript's `\b`: a letter outside ASCII is a boundary (`密钥sk_…`).
            r"(?i)(?-u:\b)(?:sk|key|token|secret|bearer|api[_-]?key|password)[-_:=\s]*[A-Za-z0-9._~+/-]{12,}(?-u:\b)",
        )
        .expect("valid regex")
    });

    let s = u.replace_all(value, "[local path]");
    let s = w.replace_all(&s, "[local path]");
    let s = f.replace_all(&s, "[local path]");
    // Main leaves URLs alone here, and their passwords with them (.orch/ELECTRON-DEFECTS.md).
    let s = aiden_shared::redaction::redact_credential_text(&s, "[redacted]");
    // Remote summaries also mask long values that follow a credential-like word.
    let s = c.replace_all(&s, "[redacted]");
    s.chars().take(limit).collect()
}

fn map_run(run: &ScheduledRun, summary_limit: usize) -> AidenRemoteRunProjection {
    let failed = matches!(run.result, ScheduledRunResult::Error | ScheduledRunResult::Blocked);
    let raw = run.error.as_deref().unwrap_or(&run.output);
    let summary = redact_remote_summary(raw, summary_limit);
    AidenRemoteRunProjection {
        id: run.id.clone(),
        task_id: run.task_id.clone(),
        status: if failed { "failed".to_owned() } else { "succeeded".to_owned() },
        started_at: iso_ms(run.started_at).unwrap_or_default(),
        finished_at: iso_ms(run.finished_at).unwrap_or_default(),
        summary: if summary.is_empty() { None } else { Some(summary) },
        error_code: if failed {
            Some(if run.result == ScheduledRunResult::Blocked {
                "blocked".to_owned()
            } else {
                "execution_failed".to_owned()
            })
        } else {
            None
        },
    }
}

fn map_app_error(message: String) -> RemoteScheduleError {
    let lower = message.to_ascii_lowercase();
    if lower.contains("not found") {
        return RemoteScheduleError::new("not_found", "This scheduled task no longer exists.", 404);
    }
    if lower.contains("changed") || lower.contains("revision") {
        return RemoteScheduleError::new(
            "revision_conflict",
            "This scheduled task changed. Refresh it before trying again.",
            409,
        );
    }
    if lower.contains("already running") {
        return RemoteScheduleError::retryable("operation_in_progress", "This scheduled task is already running.", 409);
    }
    if [
        "workspace",
        "script",
        "provider",
        "model",
        "mcp",
        "cron",
        "schedule",
        "timezone",
        "permission",
        "prompt",
        "codemode",
        "precheck",
        "trigger",
        "quiethours",
        "dailynotificationlimit",
        "one-shot",
        "expiry",
        "sub-minute",
        "in the future",
        "one year",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        return RemoteScheduleError::new("invalid_request", redact_remote_summary(&message, 500), 400);
    }
    RemoteScheduleError::new("internal_error", "Aiden could not complete this scheduled-task request.", 500)
}

#[cfg(test)]
mod tests {
    use super::*;

    // rust-only: main leaves URLs alone, and its `\\b` is an ASCII boundary.
    #[test]
    fn run_text_for_a_phone_hides_url_passwords_and_secrets_after_other_scripts() {
        let failed = redact_remote_summary("fetch https://bob:hunter2pw@db.example/ failed", 500);
        assert!(!failed.contains("hunter2pw") && failed.contains("db.example"), "{failed}");
        for (text, secret) in [
            ("\u{5bc6}\u{94a5}token=q7Zp0xW3vN8mT2", "q7Zp0xW3vN8mT2"),
            ("\u{0442}\u{043e}\u{043a}\u{0435}\u{043d}ghp_madeupmadeupmadeup12", "ghp_madeup"),
        ] {
            let safe = redact_remote_summary(text, 500);
            assert!(!safe.contains(secret), "{safe}");
        }
    }

    // Bounds: main/services/aiden-remote-schedules.ts:264-277. Masking by name is rust-only.
    #[test]
    fn tool_arguments_for_a_phone_are_bounded_and_hide_what_a_secret_name_owns() {
        let safe = redact_json_value(&serde_json::json!({
            "password": "hunter2secret", "db_password": ["a"], "botToken": "q7Zp", "SECRET_KEY_BASE": "q7Zp",
            "nextPageToken": "CAUQAA", "max_tokens": 5, "query": "inbox",
            "long": "x".repeat(5_000), "many": vec![1; 300],
        }));
        assert_eq!(safe["password"], "[redacted]");
        for name in ["db_password", "botToken", "SECRET_KEY_BASE"] {
            assert_eq!(safe[name], "[redacted]", "{name}");
        }
        assert_eq!(safe["nextPageToken"], "CAUQAA");
        assert_eq!((&safe["max_tokens"], &safe["query"]), (&serde_json::json!(5), &serde_json::json!("inbox")));
        assert_eq!(safe["long"].as_str().map(str::len), Some(4_000));
        assert_eq!(safe["many"].as_array().map(Vec::len), Some(200));
        let deep = (0..12).fold(serde_json::json!("end"), |inner, _| serde_json::json!([inner]));
        assert_eq!(redact_json_value(&deep).to_string(), format!("{}\"[truncated]\"{}", "[".repeat(9), "]".repeat(9)));
    }
}
