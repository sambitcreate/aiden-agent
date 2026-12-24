//! `schedule_task` agent tool: lifecycle actions (`create`, `update`, `list`,
//! `pause`, `resume`, `run_now`, `remove`), approval preparation, script/MCP
//! binding validation, and summary generation.
//!
//! Mirrors the standard (ordinary chat) half of `main/services/schedule-tool.ts`
//! and `main/services/schedule-mcp-binding.ts`. The attended Aiden Assistant tools
//! (`list_scheduled_tasks`, the create-only Assistant `schedule_task`,
//! `edit_automation`) are in [`crate::assistant_tool`].

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::cron::{assert_chat_task_cadence, next_scheduled_run};
use crate::guard::{
    ASSISTANT_SCHEDULE_EXECUTION_PROFILE, assert_safe_scheduled_prompt, recommended_scheduled_permission,
    validate_scheduled_mcp_server_ids,
};
use crate::presentation::format_scheduled_task_cadence;
use crate::store::SCRIPT_REVIEW_REQUIRED;
use crate::trigger::{
    ScheduledTaskTrigger, ScheduledTaskWatchSource, format_scheduled_task_trigger_label, is_private_watch_address,
    parse_scheduled_task_trigger,
};
use crate::types::{
    ScheduledMcpServerBinding, ScheduledRun, ScheduledScriptBinding, ScheduledTask, ScheduledTaskInput,
    ScheduledTaskMode, ScheduledTaskPermission,
};
use crate::tz::{system_timezone, validate_timezone};

pub const SCHEDULE_TOOL_NAME: &str = "schedule_task";
pub const LIST_SCHEDULED_TASKS_TOOL_NAME: &str = "list_scheduled_tasks";
pub const EDIT_AUTOMATION_TOOL_NAME: &str = "edit_automation";

/// `ASSISTANT_AUTOMATION_*_LIMIT` (`renderer/shared/assistant.ts`), shared by the standard tool.
pub(crate) const NAME_LIMIT: usize = 120;
pub(crate) const PROMPT_LIMIT: usize = 32 * 1024;
pub(crate) const CRON_LIMIT: usize = 256;
pub(crate) const TIMEZONE_LIMIT: usize = 128;
pub(crate) const TASK_ID_LIMIT: usize = 160;
pub(crate) const WORKSPACE_ID_LIMIT: usize = 160;
pub(crate) const WORKSPACE_NAME_LIMIT: usize = 120;
pub(crate) const MCP_SERVER_ID_LIMIT: usize = 160;
const MCP_SERVER_NAME_LIMIT: usize = 120;
const PROVIDER_ID_LIMIT: usize = 160;
const PROVIDER_NAME_LIMIT: usize = 120;
const MODEL_ID_LIMIT: usize = 256;
const MODEL_NAME_LIMIT: usize = 256;
/// The longest approval summary a phone can show in full.
const SUMMARY_LIMIT: usize = 1_900;
const NO_PROVIDER_SET: &str = "No provider set";
const APP_DEFAULT: &str = "App default";
/// `ACP_HARNESS_PROVIDER_IDS` (`renderer/shared/acp-harness.ts`): never an unattended fallback.
const ACP_HARNESS_PROVIDER_IDS: [&str; 1] = ["antigravity"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolMcpServer {
    pub id: String,
    pub name: String,
    pub transport: String,
    pub url: Option<String>,
    pub command: Option<String>,
    pub enabled: bool,
}

/// The rest of a configured MCP server (`McpServer`) that its connection authority and model
/// exposure read. Hosts that only know [`ToolMcpServer`] leave it at its default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolMcpServerAuthority {
    pub description: Option<String>,
    pub args: Option<Vec<String>>,
    pub env: Option<BTreeMap<String, String>>,
    pub headers: Option<BTreeMap<String, String>>,
    pub oauth: Option<Value>,
    pub auth_server_metadata_url: Option<String>,
    pub oauth_client_id: Option<String>,
    pub oauth_client_secret: Option<String>,
    pub auth_provider: Option<String>,
    pub preset_id: Option<String>,
    /// `exposure` (`auto` when absent); `hidden` switches the server off for the model.
    pub exposure: Option<String>,
    pub hidden_tools: Option<Vec<String>>,
}

/// One configured server with its full connection authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolMcpServerDetails {
    pub server: ToolMcpServer,
    pub authority: ToolMcpServerAuthority,
}

impl ToolMcpServerDetails {
    pub fn new(server: ToolMcpServer) -> Self {
        Self { server, authority: ToolMcpServerAuthority::default() }
    }

    /// `mcpServerOffersTools`: false when the server is switched off for the model.
    pub fn offers_tools(&self) -> bool {
        self.exposure() != "hidden"
    }

    fn exposure(&self) -> &str {
        match self.authority.exposure.as_deref() {
            Some(e @ ("auto" | "direct" | "hidden")) => e,
            _ => "auto",
        }
    }
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// `secretMapHash`: the sorted map's JSON digest.
fn secret_map_hash(value: &BTreeMap<String, String>) -> String {
    let map: Map<String, Value> = value.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect();
    sha256_hex(&Value::Object(map).to_string())
}

/// `mcpCredentialConnectionSnapshot` / `mcpAuthorityConnectionSnapshot`: what a schedule approval binds.
fn authority_snapshot(details: &ToolMcpServerDetails) -> Map<String, Value> {
    let (server, authority) = (&details.server, &details.authority);
    let mut map = Map::new();
    map.insert("id".into(), json!(server.id));
    map.insert("transport".into(), json!(server.transport));
    for (k, v) in [
        ("url", &server.url),
        ("command", &server.command),
        ("authServerMetadataUrl", &authority.auth_server_metadata_url),
        ("oauthClientId", &authority.oauth_client_id),
        ("authProvider", &authority.auth_provider),
        ("presetId", &authority.preset_id),
    ] {
        if let Some(v) = v {
            map.insert(k.into(), json!(v));
        }
    }
    for (k, v) in [("envHash", &authority.env), ("headersHash", &authority.headers)] {
        if let Some(m) = v {
            map.insert(k.into(), json!(secret_map_hash(m)));
        }
    }
    if let Some(args) = &authority.args {
        map.insert("args".into(), json!(args));
    }
    if let Some(oauth) = &authority.oauth {
        map.insert("oauth".into(), oauth.clone());
    }
    if let Some(secret) = &authority.oauth_client_secret {
        map.insert("oauthClientSecretHash".into(), json!(sha256_hex(secret)));
    }
    map
}

/// `mcpRuntimeConnectionSnapshot`: the older binding digest, which also covered display fields.
fn runtime_snapshot(details: &ToolMcpServerDetails) -> Map<String, Value> {
    let mut map = authority_snapshot(details);
    map.insert("name".into(), json!(details.server.name));
    if let Some(description) = &details.authority.description {
        map.insert("description".into(), json!(description));
    }
    map.insert("enabled".into(), json!(details.server.enabled));
    let exposure = details.exposure();
    if exposure != "auto" {
        map.insert("exposure".into(), json!(exposure));
    }
    let mut hidden: Vec<String> = details.authority.hidden_tools.clone().unwrap_or_default();
    hidden.sort();
    hidden.dedup();
    if !hidden.is_empty() {
        map.insert("hiddenTools".into(), json!(hidden));
    }
    map
}

/// `scheduledMcpServerBinding`: binds the server's connection authority, not its display name,
/// description or enabled flag, so renaming a connection keeps the approval.
pub fn scheduled_mcp_server_binding_for(details: &ToolMcpServerDetails) -> ScheduledMcpServerBinding {
    ScheduledMcpServerBinding {
        id: details.server.id.clone(),
        fingerprint: sha256_hex(&Value::Object(authority_snapshot(details)).to_string()),
    }
}

/// [`scheduled_mcp_server_binding_for`] for a server with no further connection fields.
pub fn scheduled_mcp_server_binding(server: &ToolMcpServer) -> ScheduledMcpServerBinding {
    scheduled_mcp_server_binding_for(&ToolMcpServerDetails::new(server.clone()))
}

const MCP_BINDING_CHANGED: &str =
    "An approved MCP server changed after this automation was confirmed. Review and approve its connector scope again.";

/// `assertScheduledMcpServerBindings(servers, bindings)`: each server, in binding order, still has
/// its approved authority (or the legacy runtime digest while otherwise unchanged).
pub fn assert_scheduled_mcp_server_bindings_for(
    servers: &[ToolMcpServerDetails],
    bindings: &[ScheduledMcpServerBinding],
) -> Result<(), String> {
    let changed = servers.len() != bindings.len()
        || servers.iter().zip(bindings).any(|(server, expected)| {
            let actual = scheduled_mcp_server_binding_for(server);
            expected.id != actual.id
                || (expected.fingerprint != actual.fingerprint
                    && expected.fingerprint != sha256_hex(&Value::Object(runtime_snapshot(server)).to_string()))
        });
    if changed { Err(MCP_BINDING_CHANGED.to_owned()) } else { Ok(()) }
}

/// Checks `expected` against the enabled servers among `current_servers`, matched by id.
pub fn assert_scheduled_mcp_server_bindings(
    expected: &[ScheduledMcpServerBinding],
    current_servers: &[ToolMcpServer],
) -> Result<(), String> {
    let mut servers = Vec::with_capacity(expected.len());
    for binding in expected {
        let Some(server) = current_servers.iter().find(|s| s.id == binding.id && s.enabled) else {
            return Err(MCP_BINDING_CHANGED.to_owned());
        };
        servers.push(ToolMcpServerDetails::new(server.clone()));
    }
    assert_scheduled_mcp_server_bindings_for(&servers, expected)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolWorkspace {
    pub id: String,
    pub name: String,
    pub folder_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolModelSelection {
    pub provider_id: String,
    pub provider_name: String,
    pub model: String,
    pub model_name: String,
    pub provider_fingerprint: Option<String>,
}

/// The app settings the tool reads for the app-default model (`AppSettings`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolAppSettings {
    pub last_provider_id: Option<String>,
    pub last_model: Option<String>,
}

/// The selectable provider behind an app default (`StoredProvider`, display fields only).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolSelectionProvider {
    pub label: Option<String>,
    pub default_model: Option<String>,
    /// `modelMetadata[model].name`.
    pub model_names: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleToolAccess {
    Standard {
        default_workspace_id: Option<String>,
        origin_chat_id: Option<String>,
        model_selection: Option<ToolModelSelection>,
    },
    AssistantAttended {
        model_selection: ToolModelSelection,
    },
}

/// `ScheduledTaskApprovalDetails` (`renderer/shared/assistant.ts`): the exact state the
/// scheduled-task approval card shows and the tool then saves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTaskApprovalDetails {
    pub kind: String,
    pub action: String,
    pub task_id: Option<String>,
    pub expected_updated_at: Option<i64>,
    pub enabled: bool,
    pub name: String,
    pub prompt: Option<String>,
    pub script: Option<String>,
    pub cron: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when_label: Option<String>,
    pub timezone: String,
    pub next_run_at: i64,
    pub notify: bool,
    pub mode: ScheduledTaskMode,
    pub permission: ScheduledTaskPermission,
    pub workspace_id: Option<String>,
    pub workspace_name: Option<String>,
    pub mcp_server_ids: Vec<String>,
    pub mcp_server_names: Vec<String>,
    pub provider_id: String,
    pub provider_name: String,
    pub model: String,
    pub model_name: String,
    pub legacy_global_mcp: bool,
    pub scheduler_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub posts_in: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PreparedScheduleApproval {
    pub summary: String,
    pub details: ScheduledTaskApprovalDetails,
    pub script_binding: Option<ScheduledScriptBinding>,
    pub mcp_server_bindings: Vec<ScheduledMcpServerBinding>,
}

#[async_trait]
pub trait ScheduleToolDependencies: Send + Sync {
    async fn list(&self) -> Result<Vec<ScheduledTask>, String>;
    async fn get(&self, id: &str) -> Result<Option<ScheduledTask>, String>;
    async fn save(&self, input: ScheduledTaskInput, expected_updated_at: Option<i64>) -> Result<ScheduledTask, String>;
    async fn pause(&self, id: &str, expected_updated_at: Option<i64>) -> Result<ScheduledTask, String>;
    async fn resume(&self, id: &str, expected_updated_at: Option<i64>) -> Result<ScheduledTask, String>;
    async fn remove(&self, id: &str, expected_updated_at: Option<i64>) -> Result<(), String>;
    async fn run_now(&self, id: &str, expected_updated_at: Option<i64>) -> Result<ScheduledRun, String>;
    async fn get_workspace(&self, id: &str) -> Option<ToolWorkspace>;
    async fn list_mcp_servers(&self) -> Vec<ToolMcpServer>;
    async fn validate_script(
        &self,
        script: &str,
        workspace_root: Option<&PathBuf>,
        binding: Option<&ScheduledScriptBinding>,
    ) -> Result<ScheduledScriptBinding, String>;
    async fn is_scheduling_enabled(&self) -> bool;

    /// `save(input, expectedUpdatedAt, signal)`: a call cancelled before the commit saves nothing.
    async fn save_cancellable(
        &self,
        input: ScheduledTaskInput,
        expected_updated_at: Option<i64>,
        cancelled: Option<ScheduleToolCancelled<'_>>,
    ) -> Result<ScheduledTask, String> {
        throw_if_aborted(cancelled)?;
        self.save(input, expected_updated_at).await
    }

    /// Configured MCP servers with their full connection authority and exposure. The default
    /// knows only [`Self::list_mcp_servers`].
    async fn list_mcp_server_details(&self) -> Vec<ToolMcpServerDetails> {
        self.list_mcp_servers().await.into_iter().map(ToolMcpServerDetails::new).collect()
    }

    /// `getSettings()`: the app-default provider and model (`lastProviderId`, `lastModel`).
    async fn get_settings(&self) -> ToolAppSettings {
        ToolAppSettings::default()
    }

    /// `selectionProvider(providerId)`: display fields of the app-default provider.
    async fn selection_provider(&self, _provider_id: &str) -> Option<ToolSelectionProvider> {
        None
    }

    /// The clock a chat task's cadence is measured from.
    fn now_ms(&self) -> i64 {
        use aiden_core::Clock as _;
        aiden_core::SystemClock::new().now_ms()
    }
}

// ── Display helpers ─────────────────────────────────────────────────────────

fn is_unsafe_display_char(cp: u32) -> bool {
    cp <= 0x1f
        || (0x7f..=0x9f).contains(&cp)
        || cp == 0x061c
        || cp == 0x200e
        || cp == 0x200f
        || (0x202a..=0x202e).contains(&cp)
        || cp == 0x2028
        || cp == 0x2029
        || (0x2066..=0x2069).contains(&cp)
}

/// `approvalDisplayValue`: one safe line for the approval card, quotes swapped for ″.
fn approval_display_value(value: Option<&str>, limit: usize, fallback: &str) -> String {
    let collapsed = value.map(|v| v.split_whitespace().collect::<Vec<_>>().join(" ").replace('"', "″"));
    let Some(candidate) = collapsed.filter(|c| !c.is_empty()) else {
        return fallback.to_owned();
    };
    let safe: String = candidate.chars().filter(|c| !is_unsafe_display_char(*c as u32)).collect();
    let safe = slice_utf16(&safe, limit);
    if safe.is_empty() { fallback.to_owned() } else { safe }
}

/// JS `string.slice(0, limit)` on UTF-16 units (never splitting a character).
fn slice_utf16(value: &str, limit: usize) -> String {
    let mut units = 0;
    let mut out = String::new();
    for ch in value.chars() {
        units += ch.len_utf16();
        if units > limit {
            break;
        }
        out.push(ch);
    }
    out
}

fn js_len(value: &str) -> usize {
    value.encode_utf16().count()
}

pub(crate) fn bounded(value: String, label: &str, limit: usize) -> Result<String, String> {
    if js_len(&value) > limit {
        return Err(format!("{label} must be {limit} characters or fewer."));
    }
    Ok(value)
}

pub(crate) fn assert_safe_display_text(value: &str, label: &str, multiline: bool) -> Result<(), String> {
    for ch in value.chars() {
        let cp = ch as u32;
        let allowed_whitespace = multiline && (cp == 0x09 || cp == 0x0a || cp == 0x0d);
        if !allowed_whitespace && is_unsafe_display_char(cp) {
            return Err(format!("{label} contains unsupported control characters."));
        }
    }
    Ok(())
}

pub(crate) fn required(value: Option<&str>, label: &str) -> Result<String, String> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("{label} is required for this action."))
}

fn required_expected_updated_at(value: Option<&Value>) -> Result<i64, String> {
    const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
    let number = value.and_then(Value::as_f64).filter(|n| n.fract() == 0.0 && *n >= 0.0 && *n <= MAX_SAFE_INTEGER);
    #[allow(clippy::cast_possible_truncation, reason = "a safe non-negative integer")]
    number.map(|n| n as i64).ok_or_else(|| "expectedUpdatedAt must be the exact revision returned by list.".to_owned())
}

fn verify_listed_task_identity(task: &ScheduledTask, expected_name: Option<&str>) -> Result<(), String> {
    let name = bounded(required(expected_name, "taskName")?, "taskName", NAME_LIMIT)?;
    assert_safe_display_text(&name, "taskName", false)?;
    if name != task.name {
        return Err("This scheduled task changed. List tasks again before trying again.".to_owned());
    }
    Ok(())
}

fn approval_schedule_label(cron: Option<&str>, timezone: Option<&str>, keeps_existing_timezone: bool) -> String {
    let explicit = approval_display_value(timezone, TIMEZONE_LIMIT, "");
    let resolved = if explicit.is_empty() { system_timezone() } else { explicit.clone() };
    let cadence = format_scheduled_task_cadence(cron.map(str::trim).unwrap_or(""), &resolved);
    if keeps_existing_timezone && explicit.is_empty() {
        return if cadence == "Custom schedule" {
            "custom schedule in the existing timezone".to_owned()
        } else {
            format!("{cadence} (existing timezone)")
        };
    }
    if cadence == "Custom schedule" { format!("custom schedule in {resolved}") } else { cadence }
}

// ── Arguments ───────────────────────────────────────────────────────────────

fn param<'a>(args: &'a Value, key: &str) -> Option<&'a Value> {
    args.get(key).filter(|v| !v.is_null())
}

fn str_param<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    param(args, key).and_then(Value::as_str)
}

fn bool_param(args: &Value, key: &str) -> Option<bool> {
    param(args, key).and_then(Value::as_bool)
}

fn mcp_ids_param(args: &Value) -> Option<Vec<String>> {
    param(args, "mcpServerIds")
        .and_then(Value::as_array)
        .map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

fn mode_param(args: &Value) -> Option<ScheduledTaskMode> {
    str_param(args, "mode").and_then(ScheduledTaskMode::parse)
}

fn permission_param(args: &Value) -> Option<ScheduledTaskPermission> {
    str_param(args, "permission").and_then(ScheduledTaskPermission::parse)
}

/// Whether a `schedule_task` tool invocation requires explicit user approval.
pub fn schedule_tool_requires_approval(args: &Value) -> bool {
    args.get("action").and_then(Value::as_str) != Some("list")
}

/// `toolTrigger`: the trigger a create asks for, checked strictly.
pub(crate) fn tool_trigger(value: Option<&Value>, assistant: bool) -> Result<Option<ScheduledTaskTrigger>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let trigger = parse_scheduled_task_trigger(value)?;
    match trigger {
        ScheduledTaskTrigger::Connector { .. } => Err(
            "A task that runs when a connected app has news is set up in the task editor, where you choose its source with Find sources."
                .to_owned(),
        ),
        ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Script { .. }, .. } if assistant => {
            Err("Aiden Assistant automations can watch a web address or run from a link, not run a script.".to_owned())
        }
        ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { .. }, .. } if assistant => {
            Err("Aiden Assistant automations cannot use codemode watches.".to_owned())
        }
        ScheduledTaskTrigger::McpEvent { .. } if assistant => {
            Err("Aiden Assistant automations cannot use MCP push event triggers.".to_owned())
        }
        ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Url { url }, every_minutes, .. } => {
            if is_private_watch_address(&url) {
                return Err("A task Aiden proposes can't watch this computer or a private network address. The person can set that up in the task editor.".to_owned());
            }
            // Its checks connect only to public addresses, wherever the name resolves.
            Ok(Some(ScheduledTaskTrigger::Watch {
                source: ScheduledTaskWatchSource::Url { url },
                every_minutes,
                every_seconds: None,
                agent_proposed: Some(true),
            }))
        }
        other => Ok(Some(other)),
    }
}

fn trigger_label_for_summary(value: Option<&Value>) -> Option<String> {
    let value = value?;
    Some(match parse_scheduled_task_trigger(value) {
        Ok(trigger) => format_scheduled_task_trigger_label(&trigger),
        Err(_) => "an invalid trigger".to_owned(),
    })
}

fn approval_task_label(args: &Value) -> String {
    let name = approval_display_value(str_param(args, "taskName"), NAME_LIMIT, "");
    if !name.is_empty() {
        return format!("\"{name}\"");
    }
    approval_display_value(str_param(args, "id"), TASK_ID_LIMIT, "?")
}

/// `summarizeScheduleToolCall`: the pending call's one-line summary, never its prompt or cron.
pub fn summarize_schedule_tool_call(args: &Value) -> String {
    let mcp_count = mcp_ids_param(args).map_or(0, |ids| ids.len());
    let mode = str_param(args, "mode");
    match args.get("action").and_then(Value::as_str) {
        Some("create") => {
            let when = trigger_label_for_summary(param(args, "trigger")).unwrap_or_else(|| {
                approval_schedule_label(str_param(args, "cron"), str_param(args, "timezone"), false)
            });
            let access = if mode == Some("script") || str_param(args, "permission") == Some("full") || mcp_count > 0 {
                "Full"
            } else {
                "read-only"
            };
            format!(
                "Create scheduled task \"{}\" ({when}) with {access} access{}",
                approval_display_value(str_param(args, "name"), NAME_LIMIT, "Untitled"),
                if mcp_count > 0 { " and MCP tools" } else { "" }
            )
        }
        Some("update") => {
            let mut changes: Vec<String> = Vec::new();
            if param(args, "name").is_some() {
                changes.push("name".into());
            }
            if param(args, "cron").is_some() {
                changes.push(format!(
                    "schedule to {}",
                    approval_schedule_label(str_param(args, "cron"), str_param(args, "timezone"), true)
                ));
            }
            if param(args, "timezone").is_some() {
                changes.push(format!(
                    "timezone to {}",
                    approval_display_value(str_param(args, "timezone"), TIMEZONE_LIMIT, "device default")
                ));
            }
            if param(args, "prompt").is_some() {
                changes.push("instructions".into());
            }
            if param(args, "script").is_some() {
                changes.push("script".into());
            }
            if let Some(mode) = mode {
                changes.push(format!("mode to {mode}"));
            }
            if param(args, "workspaceId").is_some() {
                changes.push(format!(
                    "project to {}",
                    approval_display_value(str_param(args, "workspaceId"), WORKSPACE_ID_LIMIT, "none")
                ));
            } else if bool_param(args, "clearWorkspace") == Some(true) {
                changes.push("project to none".into());
            }
            if let Some(permission) = str_param(args, "permission") {
                changes.push(format!("access to {permission}"));
            } else if mode == Some("script") || mcp_count > 0 {
                changes.push("access to full".into());
            }
            if let Some(ids) = mcp_ids_param(args) {
                changes.push(format!("{} MCP server{}", ids.len(), if ids.len() == 1 { "" } else { "s" }));
            }
            if let Some(notify) = bool_param(args, "notify") {
                changes.push(format!("notifications {}", if notify { "on" } else { "off" }));
            }
            let label = approval_task_label(args);
            if changes.is_empty() {
                format!("Update scheduled task {label}")
            } else {
                format!("Update scheduled task {label}: {}", changes.join(", "))
            }
        }
        Some("pause") => format!("Pause scheduled task {}", approval_task_label(args)),
        Some("resume") => format!("Resume scheduled task {}", approval_task_label(args)),
        Some("remove") => format!("Delete scheduled task {}", approval_task_label(args)),
        Some("run_now") => format!("Run scheduled task {} now", approval_task_label(args)),
        _ => "Manage scheduled tasks".to_owned(),
    }
}

// ── Standard approval resolution ────────────────────────────────────────────

/// `withoutBotRoutines`: a Bot's routines belong to it; the generic tool never sees them.
pub(crate) async fn visible_task(
    deps: &dyn ScheduleToolDependencies,
    id: &str,
) -> Result<Option<ScheduledTask>, String> {
    Ok(deps.get(id).await?.filter(|t| t.bot_id.is_none()))
}

async fn workspace_for(deps: &dyn ScheduleToolDependencies, id: Option<&str>) -> Result<Option<ToolWorkspace>, String> {
    let Some(id) = id else {
        return Ok(None);
    };
    deps.get_workspace(id).await.map(Some).ok_or_else(|| format!("Workspace {id} was not found."))
}

/// `selectedScheduleMcpServers`: the exact servers, each found, enabled and offered to the model.
pub(crate) async fn selected_mcp_servers(
    deps: &dyn ScheduleToolDependencies,
    ids: &[String],
) -> Result<Vec<(ToolMcpServerDetails, String)>, String> {
    let configured = deps.list_mcp_server_details().await;
    ids.iter()
        .map(|id| {
            let server = configured
                .iter()
                .find(|s| &s.server.id == id)
                .ok_or_else(|| format!("MCP server {id} was not found."))?;
            if !server.server.enabled {
                return Err(format!("MCP server \"{}\" is disabled.", server.server.name));
            }
            if !server.offers_tools() {
                return Err(format!(
                    "MCP server \"{}\" is off for the model and cannot be used by a scheduled task.",
                    server.server.name
                ));
            }
            let name = bounded(
                required(Some(&server.server.name), "MCP server name")?,
                "MCP server name",
                MCP_SERVER_NAME_LIMIT,
            )?;
            assert_safe_display_text(&name, "MCP server name", false)?;
            Ok((server.clone(), name))
        })
        .collect()
}

struct StandardScope {
    workspace_name: Option<String>,
    mcp_server_names: Vec<String>,
    mcp_server_bindings: Vec<ScheduledMcpServerBinding>,
}

/// `standardScope`: one project or exact MCP servers, never both.
async fn standard_scope(
    deps: &dyn ScheduleToolDependencies,
    input: &ScheduledTaskInput,
) -> Result<StandardScope, String> {
    let workspace = workspace_for(deps, input.workspace_id.as_deref()).await?;
    let workspace_name = match workspace {
        Some(w) => {
            let name = bounded(required(Some(&w.name), "Project name")?, "Project name", WORKSPACE_NAME_LIMIT)?;
            assert_safe_display_text(&name, "Project name", false)?;
            Some(name)
        }
        None => None,
    };
    let ids = input.mcp_server_ids.clone().unwrap_or_default();
    if input.workspace_id.is_some() && !ids.is_empty() {
        return Err("Scheduled tasks must choose either one project or MCP servers, not both.".to_owned());
    }
    if ids.is_empty() {
        return Ok(StandardScope { workspace_name, mcp_server_names: Vec::new(), mcp_server_bindings: Vec::new() });
    }
    let selected = selected_mcp_servers(deps, &ids).await?;
    Ok(StandardScope {
        workspace_name,
        mcp_server_names: selected.iter().map(|(_, name)| name.clone()).collect(),
        mcp_server_bindings: selected.iter().map(|(server, _)| scheduled_mcp_server_binding_for(server)).collect(),
    })
}

#[derive(Debug, Clone, Default)]
struct StandardDefaultModel {
    provider_id: Option<String>,
    model: Option<String>,
    provider_label: Option<String>,
    model_label: Option<String>,
}

/// `resolveStandardDefaultModel`: the app default, never an ACP harness.
async fn resolve_standard_default_model(deps: &dyn ScheduleToolDependencies) -> StandardDefaultModel {
    let settings = deps.get_settings().await;
    let Some(provider_id) = settings
        .last_provider_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty() && !ACP_HARNESS_PROVIDER_IDS.contains(id))
        .map(str::to_owned)
    else {
        return StandardDefaultModel::default();
    };
    let provider = deps.selection_provider(&provider_id).await;
    let model =
        settings.last_model.as_deref().map(str::trim).filter(|m| !m.is_empty()).map(str::to_owned).or_else(|| {
            provider
                .as_ref()
                .and_then(|p| p.default_model.as_deref())
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_owned)
        });
    let provider_label =
        provider.as_ref().and_then(|p| p.label.as_deref()).map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned);
    let model_label = model.as_ref().and_then(|m| {
        provider.as_ref().and_then(|p| p.model_names.get(m)).map(|n| n.trim().to_owned()).filter(|n| !n.is_empty())
    });
    StandardDefaultModel { provider_id: Some(provider_id), model, provider_label, model_label }
}

fn standard_default_selection(defaults: &StandardDefaultModel) -> ToolModelSelection {
    let Some(provider_id) = &defaults.provider_id else {
        return ToolModelSelection {
            provider_id: "no-provider".into(),
            provider_name: NO_PROVIDER_SET.into(),
            model: "no-model".into(),
            model_name: NO_PROVIDER_SET.into(),
            provider_fingerprint: Some("sha256:unbound".into()),
        };
    };
    let provider_name = match &defaults.provider_label {
        Some(label) => {
            approval_display_value(Some(&format!("App default ({label})")), PROVIDER_NAME_LIMIT, APP_DEFAULT)
        }
        None => APP_DEFAULT.to_owned(),
    };
    ToolModelSelection {
        provider_id: approval_display_value(Some(provider_id), PROVIDER_ID_LIMIT, "no-provider"),
        provider_name,
        model: approval_display_value(
            Some(defaults.model.as_deref().unwrap_or("app-default")),
            MODEL_ID_LIMIT,
            "app-default",
        ),
        model_name: match &defaults.model {
            Some(model) => approval_display_value(
                Some(defaults.model_label.as_deref().unwrap_or(model)),
                MODEL_NAME_LIMIT,
                APP_DEFAULT,
            ),
            None => APP_DEFAULT.to_owned(),
        },
        provider_fingerprint: Some("sha256:unbound".into()),
    }
}

/// The shared half of `validateAssistantScheduleModelSelection`: bounds and safe text.
pub(crate) fn validate_model_selection(selection: &ToolModelSelection) -> Result<ToolModelSelection, String> {
    let provider_id =
        bounded(required(Some(&selection.provider_id), "Provider ID")?, "Provider ID", PROVIDER_ID_LIMIT)?;
    let provider_name =
        bounded(required(Some(&selection.provider_name), "Provider name")?, "Provider name", PROVIDER_NAME_LIMIT)?;
    let model = bounded(required(Some(&selection.model), "Model ID")?, "Model ID", MODEL_ID_LIMIT)?;
    let model_name = bounded(required(Some(&selection.model_name), "Model name")?, "Model name", MODEL_NAME_LIMIT)?;
    for (value, label) in [
        (&provider_id, "Provider ID"),
        (&provider_name, "Provider name"),
        (&model, "Model ID"),
        (&model_name, "Model name"),
    ] {
        assert_safe_display_text(value, label, false)?;
    }
    Ok(ToolModelSelection {
        provider_id,
        provider_name,
        model,
        model_name,
        provider_fingerprint: selection.provider_fingerprint.clone(),
    })
}

fn standard_selection(
    existing: Option<&ScheduledTask>,
    selection: Option<&ToolModelSelection>,
    defaults: &StandardDefaultModel,
) -> Result<ToolModelSelection, String> {
    if let Some(task) = existing
        && let (Some(provider_id), Some(model)) = (&task.provider_id, &task.model)
    {
        return Ok(ToolModelSelection {
            provider_id: provider_id.clone(),
            provider_name: provider_id.clone(),
            model: model.clone(),
            model_name: model.clone(),
            provider_fingerprint: task
                .provider_fingerprint
                .clone()
                .or_else(|| selection.and_then(|s| s.provider_fingerprint.clone()))
                .or_else(|| Some("sha256:unbound".into())),
        });
    }
    if let Some(selection) = selection {
        return validate_model_selection(selection);
    }
    Ok(standard_default_selection(defaults))
}

fn script_location_label(binding: &ScheduledScriptBinding) -> String {
    format!("{} .aiden/scripts", if binding.location == "workspace" { "Workspace" } else { "Global" })
}

/// `scheduledTaskScriptName`: the script a task executes, if any.
fn scheduled_task_script_name(input: &ScheduledTaskInput) -> Option<String> {
    if input.mode == Some(ScheduledTaskMode::Script) {
        return Some(input.script.clone().unwrap_or_default());
    }
    match &input.trigger {
        Some(Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Script { script }, .. })) => {
            Some(script.clone())
        }
        _ => None,
    }
}

pub(crate) fn same_string_list(left: Option<&[String]>, right: &[String]) -> bool {
    left.unwrap_or_default() == right
}

fn input_from_task(task: &ScheduledTask) -> ScheduledTaskInput {
    ScheduledTaskInput {
        id: Some(task.id.clone()),
        name: task.name.clone(),
        enabled: Some(task.enabled),
        mode: Some(task.mode),
        cron: task.cron.clone(),
        timezone: Some(task.timezone.clone()),
        workspace_id: task.workspace_id.clone(),
        provider_id: task.provider_id.clone(),
        model: task.model.clone(),
        provider_fingerprint: task.provider_fingerprint.clone(),
        prompt: task.prompt.clone(),
        script: task.script.clone(),
        script_selection: None,
        script_binding: task.script_binding.clone(),
        permission: Some(task.permission),
        mcp_server_ids: task.mcp_server_ids.clone(),
        mcp_server_bindings: task.mcp_server_bindings.clone(),
        execution_profile: task.execution_profile.clone(),
        web_search_enabled: Some(task.web_search_enabled),
        origin_chat_id: task.origin_chat_id.clone(),
        trigger: task.trigger.clone().map(Some),
        run_at: task.run_at.map(Some),
        expires_at: task.expires_at.map(Some),
        precheck: task.precheck.clone().map(Some),
        codemode_binding: task.codemode_binding.clone(),
        precheck_binding: task.precheck_binding.clone(),
        bot_id: task.bot_id.clone(),
        routine_schedule: task.routine_schedule.clone(),
        source_proposal_id: task.source_proposal_id.clone(),
        wake_up: task.wake_up.clone(),
        notify: Some(task.notify),
        ..ScheduledTaskInput::default()
    }
}

/// `chatBindingForCreate`: a created task posts into the chat that made it when it shares the
/// chat's workspace, unless `post_in_chat` is false.
fn chat_binding_for_create(
    args: &Value,
    workspace_id: Option<&str>,
    origin_chat_id: Option<&str>,
    chat_workspace_id: Option<&str>,
) -> Result<Option<String>, String> {
    let post_in_chat = param(args, "post_in_chat");
    if post_in_chat.is_some_and(|v| !v.is_boolean()) {
        return Err("post_in_chat must be true or false.".to_owned());
    }
    let post_in_chat = post_in_chat.and_then(Value::as_bool);
    let same_workspace = origin_chat_id.is_some() && workspace_id.is_some() && workspace_id == chat_workspace_id;
    if post_in_chat == Some(true) && !same_workspace {
        return Err(if origin_chat_id.is_some() {
            "A task can post into this chat only when it runs in this chat's workspace. Leave post_in_chat unset to run it in its own chat."
        } else {
            "This conversation can't receive scheduled task results. Leave post_in_chat unset to run the task in its own chat."
        }
        .to_owned());
    }
    Ok((post_in_chat != Some(false) && same_workspace).then(|| origin_chat_id.unwrap_or_default().to_owned()))
}

#[derive(Debug, Clone)]
struct PreparedStandard {
    input: ScheduledTaskInput,
    expected_updated_at: Option<i64>,
    details: ScheduledTaskApprovalDetails,
    summary: String,
}

fn standard_approval_summary(details: &ScheduledTaskApprovalDetails) -> String {
    let verb = match details.action.as_str() {
        "create" => "Create",
        "update" => "Update",
        "pause" => "Pause",
        "resume" => "Resume",
        "remove" => "Delete",
        _ => "Run now",
    };
    let cadence = details
        .when_label
        .clone()
        .unwrap_or_else(|| approval_schedule_label(Some(&details.cron), Some(&details.timezone), false));
    let scope = if let Some(workspace_name) = &details.workspace_name {
        format!(
            "project {} ({})",
            approval_display_value(Some(workspace_name), WORKSPACE_NAME_LIMIT, "unknown"),
            approval_display_value(details.workspace_id.as_deref(), WORKSPACE_ID_LIMIT, "unknown")
        )
    } else if !details.mcp_server_names.is_empty() {
        let servers: Vec<String> = details
            .mcp_server_names
            .iter()
            .enumerate()
            .map(|(index, name)| {
                format!(
                    "{} ({})",
                    approval_display_value(Some(name), MCP_SERVER_NAME_LIMIT, "unknown"),
                    approval_display_value(
                        details.mcp_server_ids.get(index).map(String::as_str),
                        MCP_SERVER_ID_LIMIT,
                        "unknown"
                    )
                )
            })
            .collect();
        format!("MCP {}", servers.join(", "))
    } else if details.permission == ScheduledTaskPermission::Full {
        "global host".to_owned()
    } else {
        "no write or connector scope".to_owned()
    };
    let runtime = if details.mode == ScheduledTaskMode::Script {
        format!("script {}", approval_display_value(details.script.as_deref(), PROMPT_LIMIT, "unknown"))
    } else {
        format!(
            "{} / {}",
            approval_display_value(Some(&details.provider_name), PROVIDER_NAME_LIMIT, "unknown"),
            approval_display_value(Some(&details.model_name), MODEL_NAME_LIMIT, "unknown")
        )
    };
    let legacy = if details.legacy_global_mcp { " · freezes legacy inherited MCP access" } else { "" };
    let posts_in = match details.posts_in.as_deref() {
        Some("this_chat") => " · posts in this chat",
        Some("own_chat") => " · runs in its own chat",
        _ => "",
    };
    format!(
        "{verb} scheduled task \"{}\" · {cadence} · {} access · {scope} · {runtime}{legacy}{posts_in}",
        approval_display_value(Some(&details.name), NAME_LIMIT, "Untitled"),
        if details.permission == ScheduledTaskPermission::Full { "Full" } else { "Read-only" }
    )
}

/// `resolveStandardScheduleApproval`: a sparse action resolved to the exact state shown for
/// approval and then saved.
#[allow(clippy::too_many_lines, reason = "one-to-one port of the TS resolver")]
async fn resolve_standard_schedule_approval(
    args: &Value,
    selection: Option<&ToolModelSelection>,
    deps: &dyn ScheduleToolDependencies,
    default_workspace_id: Option<&str>,
    origin_chat_id: Option<&str>,
) -> Result<PreparedStandard, String> {
    let from = deps.now_ms();
    let action = match args.get("action").and_then(Value::as_str) {
        Some(a @ ("create" | "update" | "pause" | "resume" | "remove" | "run_now")) => a.to_owned(),
        _ => return Err("A mutating scheduled-task action is required.".to_owned()),
    };
    let mut existing: Option<ScheduledTask> = None;
    let mut expected_updated_at = None;
    let mut legacy_global_mcp = false;
    if action != "create" {
        let id = required(str_param(args, "id"), "id")?;
        let expected = required_expected_updated_at(param(args, "expectedUpdatedAt"))?;
        expected_updated_at = Some(expected);
        let task = visible_task(deps, &id).await?.ok_or_else(|| format!("Scheduled task {id} was not found."))?;
        verify_listed_task_identity(&task, str_param(args, "taskName"))?;
        if task.updated_at != expected {
            return Err("This scheduled task changed. List tasks again before trying again.".to_owned());
        }
        if action == "update" && task.execution_profile.as_deref() == Some(ASSISTANT_SCHEDULE_EXECUTION_PROFILE) {
            return Err("This automation is protected by Aiden Assistant. Edit it from the Aiden Assistant so its pinned execution profile can be re-approved.".to_owned());
        }
        existing = Some(task);
    }
    let mut defaults: Option<StandardDefaultModel> = None;

    if action != "create" && param(args, "trigger").is_some() {
        return Err("trigger applies only when creating a task. Change when a task runs in its settings.".to_owned());
    }
    if action != "create" && param(args, "post_in_chat").is_some() {
        return Err("post_in_chat applies only when creating a task. To stop a task posting into a chat, choose Use its own chat in its settings.".to_owned());
    }

    let mut input: ScheduledTaskInput;
    if action == "create" || action == "update" {
        let clear_workspace = bool_param(args, "clearWorkspace") == Some(true);
        let explicit_workspace = str_param(args, "workspaceId").map(str::trim).filter(|w| !w.is_empty());
        if explicit_workspace.is_some() && clear_workspace {
            return Err("workspaceId and clearWorkspace cannot be used together.".to_owned());
        }
        if action == "update" {
            let changed = [
                "name",
                "cron",
                "timezone",
                "mode",
                "prompt",
                "script",
                "workspaceId",
                "clearWorkspace",
                "permission",
                "mcpServerIds",
                "notify",
            ]
            .iter()
            .any(|key| param(args, key).is_some())
                || crate::tool_options::has_enhanced_update_field(args);
            if !changed {
                return Err("Update requires at least one field to change.".to_owned());
            }
        }
        let mode = mode_param(args).or(existing.as_ref().map(|t| t.mode)).unwrap_or(ScheduledTaskMode::Llm);
        let trigger = if action == "create" { tool_trigger(param(args, "trigger"), false)? } else { None };
        if trigger.is_some() && mode != ScheduledTaskMode::Llm {
            return Err("A task that runs from a trigger asks Aiden; use mode llm.".to_owned());
        }
        let effective_trigger = trigger.clone().or_else(|| existing.as_ref().and_then(|t| t.trigger.clone()));
        let is_mcp_event = matches!(effective_trigger, Some(ScheduledTaskTrigger::McpEvent { .. }));
        let workspace_id: Option<String> = if clear_workspace {
            None
        } else {
            explicit_workspace
                .map(str::to_owned)
                .or_else(|| existing.as_ref().and_then(|t| t.workspace_id.clone()).filter(|w| !w.is_empty()))
                .or_else(|| {
                    if action == "create" && !is_mcp_event { default_workspace_id.map(str::to_owned) } else { None }
                })
        };
        let enh = crate::tool_options::resolve_tool_enhancements(
            args,
            existing.as_ref(),
            mode,
            effective_trigger.as_ref(),
            from,
            deps,
        )
        .await?;
        let trigger_script = match &effective_trigger {
            Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Script { script }, .. }) => {
                Some(script.clone())
            }
            _ => None,
        };
        let workspace = workspace_for(deps, workspace_id.as_deref()).await?;
        let workspace_root = workspace.as_ref().map(|w| w.folder_path.clone());
        let mut prompt = None;
        let mut script = None;
        let mut script_binding = None;
        let requested_permission = permission_param(args)
            .or(existing.as_ref().map(|t| t.permission))
            .unwrap_or(ScheduledTaskPermission::ReadOnly);
        if mode == ScheduledTaskMode::Llm {
            let text = required(
                str_param(args, "prompt").or_else(|| existing.as_ref().and_then(|t| t.prompt.as_deref())),
                "prompt",
            )?;
            let text = bounded(text, "prompt", PROMPT_LIMIT)?;
            assert_safe_display_text(&text, "Task prompt", true)?;
            assert_safe_scheduled_prompt(&text)?;
            if let Some(watch_script) = &trigger_script {
                if requested_permission != ScheduledTaskPermission::Full {
                    return Err(
                        "A script watch runs a script unattended, so the task needs Full permission.".to_owned()
                    );
                }
                let watch_script = bounded(watch_script.clone(), "script", PROMPT_LIMIT)?;
                assert_safe_display_text(&watch_script, "Script name", false)?;
                script_binding = Some(deps.validate_script(&watch_script, workspace_root.as_ref(), None).await?);
            }
            prompt = Some(text);
        } else {
            if permission_param(args) == Some(ScheduledTaskPermission::ReadOnly) {
                return Err("Script tasks require Full permission.".to_owned());
            }
            let name = required(
                str_param(args, "script").or_else(|| existing.as_ref().and_then(|t| t.script.as_deref())),
                "script",
            )?;
            let name = bounded(name, "script", PROMPT_LIMIT)?;
            assert_safe_display_text(&name, "Script name", false)?;
            script_binding = Some(deps.validate_script(&name, workspace_root.as_ref(), None).await?);
            script = Some(name);
        }
        let mut mcp_server_ids: Vec<String> = Vec::new();
        if mode == ScheduledTaskMode::Llm {
            let requested_ids = mcp_ids_param(args);
            if requested_permission == ScheduledTaskPermission::ReadOnly
                && requested_ids.as_ref().is_some_and(|ids| !ids.is_empty())
            {
                return Err("MCP-enabled scheduled tasks require Full permission.".to_owned());
            }
            let explicit = if requested_permission == ScheduledTaskPermission::ReadOnly {
                Some(Vec::new())
            } else {
                let candidate = requested_ids.or_else(|| existing.as_ref().and_then(|t| t.mcp_server_ids.clone()));
                validate_scheduled_mcp_server_ids(candidate.as_deref())?
            };
            if let Some(ids) = explicit {
                mcp_server_ids = ids;
            } else if let Some(task) = &existing
                && requested_permission == ScheduledTaskPermission::Full
                && workspace_id.is_none()
                && task.mode == ScheduledTaskMode::Llm
                && task.permission == ScheduledTaskPermission::Full
                && task.workspace_id.is_none()
                && task.mcp_server_ids.is_none()
            {
                legacy_global_mcp = true;
                mcp_server_ids = deps
                    .list_mcp_server_details()
                    .await
                    .into_iter()
                    .filter(|s| s.server.enabled && s.offers_tools())
                    .map(|s| s.server.id)
                    .collect();
            }
        }
        if workspace_id.is_some() && !mcp_server_ids.is_empty() {
            return Err("Scheduled tasks must choose either one project or MCP servers, not both.".to_owned());
        }
        let existing_provider = existing.as_ref().and_then(|t| t.provider_id.as_ref());
        if mode == ScheduledTaskMode::Llm && existing_provider.is_none() && selection.is_none() {
            let app_default = resolve_standard_default_model(deps).await;
            let switching = existing.as_ref().is_some_and(|t| t.mode != ScheduledTaskMode::Llm);
            if app_default.provider_id.is_none() && (action == "create" || switching) {
                return Err(if action == "create" {
                    "Choose a provider before creating this scheduled task (no app default is set)."
                } else {
                    "Choose a provider before switching this scheduled task to LLM mode (no app default is set)."
                }
                .to_owned());
            }
            defaults = Some(app_default);
        }
        if defaults.is_none()
            && selection.is_none()
            && existing.as_ref().is_none_or(|t| t.provider_id.is_none() || t.model.is_none())
        {
            defaults = Some(resolve_standard_default_model(deps).await);
        }
        let selected = standard_selection(
            existing.as_ref(),
            selection,
            defaults.as_ref().unwrap_or(&StandardDefaultModel::default()),
        )?;
        let name = bounded(
            required(str_param(args, "name").or_else(|| existing.as_ref().map(|t| t.name.as_str())), "name")?,
            "name",
            NAME_LIMIT,
        )?;
        let cron = if effective_trigger.is_some() || enh.effective_run_at.is_some() {
            String::new()
        } else {
            bounded(
                required(str_param(args, "cron").or_else(|| existing.as_ref().map(|t| t.cron.as_str())), "cron")?,
                "cron",
                CRON_LIMIT,
            )?
        };
        let timezone = validate_timezone(
            &str_param(args, "timezone")
                .map(str::to_owned)
                .or_else(|| existing.as_ref().map(|t| t.timezone.clone()))
                .unwrap_or_else(system_timezone),
        )?;
        let permission = if mode == ScheduledTaskMode::Script || !mcp_server_ids.is_empty() {
            ScheduledTaskPermission::Full
        } else {
            requested_permission
        };
        input = ScheduledTaskInput {
            id: existing.as_ref().map(|t| t.id.clone()),
            name,
            enabled: Some(existing.as_ref().is_none_or(|t| t.enabled)),
            mode: Some(mode),
            cron,
            timezone: Some(timezone),
            workspace_id: workspace_id.clone(),
            provider_id: existing
                .as_ref()
                .and_then(|t| t.provider_id.clone())
                .or_else(|| selection.map(|_| selected.provider_id.clone())),
            model: existing
                .as_ref()
                .and_then(|t| t.model.clone())
                .or_else(|| selection.map(|_| selected.model.clone())),
            provider_fingerprint: existing
                .as_ref()
                .and_then(|t| t.provider_fingerprint.clone())
                .or_else(|| selection.and_then(|_| selected.provider_fingerprint.clone())),
            prompt,
            script,
            script_selection: None,
            script_binding,
            permission: Some(permission),
            mcp_server_ids: (mode == ScheduledTaskMode::Llm).then_some(mcp_server_ids),
            mcp_server_bindings: None,
            execution_profile: existing.as_ref().and_then(|t| t.execution_profile.clone()),
            web_search_enabled: existing.as_ref().map(|t| t.web_search_enabled),
            origin_chat_id: None,
            trigger: trigger.clone().map(Some),
            bot_id: existing.as_ref().and_then(|t| t.bot_id.clone()),
            routine_schedule: existing.as_ref().and_then(|t| t.routine_schedule.clone()),
            source_proposal_id: existing.as_ref().and_then(|t| t.source_proposal_id.clone()),
            wake_up: existing.as_ref().and_then(|t| t.wake_up.clone()),
            notify: bool_param(args, "notify").or(existing.as_ref().map(|t| t.notify)),
            run_at: enh.run_at,
            expires_at: enh.expires_at,
            precheck: enh.precheck,
            codemode_binding: enh.codemode_binding,
            precheck_binding: enh.precheck_binding,
            ..ScheduledTaskInput::default()
        };
        if action == "create" {
            let bound = chat_binding_for_create(args, workspace_id.as_deref(), origin_chat_id, default_workspace_id)?;
            if let Some(chat_id) = bound {
                // A trigger or one-shot run_at has no cron floor.
                if trigger.is_none() && enh.effective_run_at.is_none() {
                    let timezone = input.timezone.clone().unwrap_or_else(system_timezone);
                    if assert_chat_task_cadence(&input.cron, &timezone, from).is_err() {
                        return Err("This task would run more often than every 15 minutes, so it can't post into this chat. Choose a slower schedule, or set post_in_chat to false so it runs in its own chat.".to_owned());
                    }
                }
                input.origin_chat_id = Some(chat_id);
            }
        }
        assert_safe_display_text(&input.name, "Task name", false)?;
        if trigger.is_none() && enh.effective_run_at.is_none() {
            assert_safe_display_text(&input.cron, "Cron schedule", false)?;
        }
    } else {
        let task = existing.as_ref().ok_or_else(|| "Scheduled task was not found.".to_owned())?;
        input = input_from_task(task);
        if (action == "run_now" || action == "resume")
            && scheduled_task_script_name(&input).is_some()
            && task.script_binding.is_none()
        {
            return Err(SCRIPT_REVIEW_REQUIRED.to_owned());
        }
        if task.mode == ScheduledTaskMode::Llm
            && task.permission == ScheduledTaskPermission::Full
            && task.workspace_id.is_none()
            && task.mcp_server_ids.is_none()
        {
            legacy_global_mcp = true;
            if action == "run_now" || action == "resume" {
                return Err("This legacy Full task still inherits every enabled MCP server. Update it first so Aiden can show and freeze the exact connector scope before it runs.".to_owned());
            }
            input.mcp_server_ids = Some(
                deps.list_mcp_server_details()
                    .await
                    .into_iter()
                    .filter(|s| s.server.enabled && s.offers_tools())
                    .map(|s| s.server.id)
                    .collect(),
            );
        }
    }

    let scope = standard_scope(deps, &input).await?;
    let input_ids = input.mcp_server_ids.clone().unwrap_or_default();
    if same_string_list(existing.as_ref().and_then(|t| t.mcp_server_ids.as_deref()), &input_ids) {
        input.mcp_server_bindings = existing.as_ref().and_then(|t| t.mcp_server_bindings.clone());
    } else if !input_ids.is_empty() {
        input.mcp_server_bindings = Some(scope.mcp_server_bindings.clone());
    }
    if defaults.is_none() && selection.is_none() {
        defaults = Some(resolve_standard_default_model(deps).await);
    }
    let selected = standard_selection(
        existing.as_ref(),
        selection,
        defaults.as_ref().unwrap_or(&StandardDefaultModel::default()),
    )?;
    let scheduler_enabled = deps.is_scheduling_enabled().await;
    let saved_trigger = match &input.trigger {
        Some(Some(t)) => Some(t.clone()),
        Some(None) => None,
        None => existing.as_ref().and_then(|t| t.trigger.clone()).filter(|_| action != "create" && action != "update"),
    };
    let saved_run_at =
        input.run_at.flatten().or_else(|| existing.as_ref().and_then(|t| t.run_at).filter(|_| input.run_at.is_none()));
    let cron = if saved_trigger.is_some() || saved_run_at.is_some() {
        String::new()
    } else {
        required(Some(&input.cron), "cron")?
    };
    let timezone = validate_timezone(&input.timezone.clone().unwrap_or_else(system_timezone))?;
    let when_label = saved_trigger
        .as_ref()
        .map(|t| match t {
            ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Script { .. }, .. } => format!(
                "{} · {}",
                format_scheduled_task_trigger_label(t),
                input.script_binding.as_ref().map_or_else(|| "Review required".to_owned(), script_location_label)
            ),
            _ => format_scheduled_task_trigger_label(t),
        })
        .or_else(|| saved_run_at.map(|ts| format!("Once at {ts}")));
    let mode = input.mode.unwrap_or(ScheduledTaskMode::Llm);
    let next_run_at = if saved_trigger.is_some() {
        0
    } else if let Some(ts) = saved_run_at {
        ts
    } else {
        next_scheduled_run(&cron, &timezone, from)?
    };
    let details = ScheduledTaskApprovalDetails {
        kind: "scheduled-task".into(),
        action: action.clone(),
        task_id: existing.as_ref().map(|t| t.id.clone()),
        expected_updated_at,
        enabled: input.enabled.unwrap_or(true),
        name: required(Some(&input.name), "name")?,
        prompt: if mode == ScheduledTaskMode::Llm { Some(required(input.prompt.as_deref(), "prompt")?) } else { None },
        script: if mode == ScheduledTaskMode::Script {
            Some(format!(
                "{} · {}",
                required(input.script.as_deref(), "script")?,
                input.script_binding.as_ref().map_or_else(|| "Review required".to_owned(), script_location_label)
            ))
        } else {
            None
        },
        cron,
        when_label,
        timezone,
        next_run_at,
        notify: input.notify != Some(false),
        mode,
        permission: if mode == ScheduledTaskMode::Script {
            ScheduledTaskPermission::Full
        } else {
            input.permission.unwrap_or(ScheduledTaskPermission::ReadOnly)
        },
        workspace_id: input.workspace_id.clone(),
        workspace_name: scope.workspace_name,
        mcp_server_ids: input_ids,
        mcp_server_names: scope.mcp_server_names,
        provider_id: selected.provider_id,
        provider_name: selected.provider_name,
        model: selected.model,
        model_name: selected.model_name,
        legacy_global_mcp,
        scheduler_enabled,
        posts_in: posts_in_for_approval(&action, &input, existing.as_ref(), origin_chat_id),
    };
    let summary = standard_approval_summary(&details);
    if js_len(&summary) > SUMMARY_LIMIT {
        return Err("The exact scheduled-task scope is too large to review safely. Use fewer or shorter MCP server identities, then try again.".to_owned());
    }
    Ok(PreparedStandard { input, expected_updated_at, details, summary })
}

/// `postsInForApproval`: the card's "Posts in" row.
fn posts_in_for_approval(
    action: &str,
    input: &ScheduledTaskInput,
    existing: Option<&ScheduledTask>,
    origin_chat_id: Option<&str>,
) -> Option<String> {
    if action == "create" {
        return Some(if input.origin_chat_id.is_some() { "this_chat" } else { "own_chat" }.to_owned());
    }
    match existing.and_then(|t| t.origin_chat_id.as_deref()) {
        None => Some("own_chat".to_owned()),
        Some(chat) if Some(chat) == origin_chat_id => Some("this_chat".to_owned()),
        Some(_) => None,
    }
}

// ── Approval hand-off ───────────────────────────────────────────────────────

/// Approval state belongs to the invocation, not the model's arguments: an approved call's
/// resolved state is kept here, keyed by the exact arguments and the chat it ran in, so a
/// model can't forge it inside its own arguments.
fn prepared_cache() -> &'static Mutex<VecDeque<(String, PreparedStandard)>> {
    static CACHE: OnceLock<Mutex<VecDeque<(String, PreparedStandard)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(VecDeque::new()))
}

const PREPARED_CACHE_LIMIT: usize = 64;

fn prepared_key(args: &Value, default_workspace_id: Option<&str>, origin_chat_id: Option<&str>) -> String {
    json!([args, default_workspace_id, origin_chat_id]).to_string()
}

fn remember_prepared(key: String, prepared: PreparedStandard) {
    if let Ok(mut cache) = prepared_cache().lock() {
        cache.retain(|(k, _)| k != &key);
        cache.push_back((key, prepared));
        while cache.len() > PREPARED_CACHE_LIMIT {
            cache.pop_front();
        }
    }
}

fn attached_prepared(key: &str) -> Option<PreparedStandard> {
    prepared_cache().lock().ok()?.iter().find(|(k, _)| k == key).map(|(_, p)| p.clone())
}

/// `prepareStandardScheduleApproval(value, selection, deps)` for a call outside any chat.
pub async fn prepare_standard_schedule_approval(
    args: &mut Value,
    model_selection: Option<&ToolModelSelection>,
    deps: &dyn ScheduleToolDependencies,
) -> Result<PreparedScheduleApproval, String> {
    prepare_standard_schedule_approval_in(args, model_selection, deps, None, None).await
}

/// `prepareStandardScheduleApproval(value, selection, deps, defaultWorkspaceId, originChatId)`:
/// resolves a sparse standard action to the exact state the card shows, and keeps it for the
/// approved call so what runs is what was approved.
pub async fn prepare_standard_schedule_approval_in(
    args: &Value,
    model_selection: Option<&ToolModelSelection>,
    deps: &dyn ScheduleToolDependencies,
    default_workspace_id: Option<&str>,
    origin_chat_id: Option<&str>,
) -> Result<PreparedScheduleApproval, String> {
    if !args.is_object() {
        return Err("Scheduled task arguments are invalid.".to_owned());
    }
    let prepared =
        resolve_standard_schedule_approval(args, model_selection, deps, default_workspace_id, origin_chat_id).await?;
    remember_prepared(prepared_key(args, default_workspace_id, origin_chat_id), prepared.clone());
    Ok(PreparedScheduleApproval {
        summary: prepared.summary,
        details: prepared.details,
        script_binding: prepared.input.script_binding,
        mcp_server_bindings: prepared.input.mcp_server_bindings.unwrap_or_default(),
    })
}

// ── The tool ────────────────────────────────────────────────────────────────

/// `taskSummary`: what the tool hands back about a task (never its prompt or script).
fn task_summary(task: &ScheduledTask) -> Value {
    let mut map = Map::new();
    map.insert("id".into(), json!(task.id));
    map.insert("name".into(), json!(task.name));
    map.insert("enabled".into(), json!(task.enabled));
    map.insert("mode".into(), json!(task.mode));
    map.insert("cron".into(), json!(task.cron));
    map.insert("timezone".into(), json!(task.timezone));
    let mut optional = |key: &str, value: Value| {
        if !value.is_null() {
            map.insert(key.into(), value);
        }
    };
    optional("workspaceId", json!(task.workspace_id));
    optional("permission", json!(task.permission));
    optional("mcpServerIds", json!(task.mcp_server_ids));
    optional("notify", json!(task.notify));
    optional("nextRunAt", json!(task.next_run_at));
    optional("lastRunAt", json!(task.last_run_at));
    optional("lastResult", json!(task.last_result));
    optional("updatedAt", json!(task.updated_at));
    optional("postsInChat", json!(task.origin_chat_id.is_some()));
    if let Some(trigger) = &task.trigger {
        optional("trigger", json!(format_scheduled_task_trigger_label(trigger)));
    }
    crate::tool_options::append_enhanced_task_summary(task, &mut map);
    Value::Object(map)
}

/// `assistantTaskSummary`: what `list_scheduled_tasks` hands the Aiden Assistant.
pub(crate) fn assistant_task_summary(task: &ScheduledTask) -> Value {
    let mut map = Map::new();
    map.insert("id".into(), json!(task.id));
    map.insert("name".into(), json!(task.name));
    map.insert("enabled".into(), json!(task.enabled));
    map.insert("mode".into(), json!(task.mode));
    map.insert("cron".into(), json!(task.cron));
    map.insert("timezone".into(), json!(task.timezone));
    map.insert("workspaceId".into(), json!(task.workspace_id));
    map.insert("permission".into(), json!(task.permission));
    map.insert("mcpServerIds".into(), json!(task.mcp_server_ids.clone().unwrap_or_default()));
    map.insert("notify".into(), json!(task.notify));
    map.insert("updatedAt".into(), json!(task.updated_at));
    map.insert(
        "editable".into(),
        json!(
            task.mode == ScheduledTaskMode::Llm
                && task.execution_profile.as_deref() == Some(ASSISTANT_SCHEDULE_EXECUTION_PROFILE)
        ),
    );
    if let Some(trigger) = &task.trigger {
        map.insert("trigger".into(), json!(format_scheduled_task_trigger_label(trigger)));
    }
    map.insert("nextRunAt".into(), json!(task.next_run_at));
    map.insert("lastRunAt".into(), json!(task.last_run_at));
    map.insert("lastResult".into(), json!(task.last_result));
    Value::Object(map)
}

/// `createAssistantScheduleListTool(...).execute({})`: saved automations of the person's own
/// (never a Bot routine), with the scheduler's enabled state.
pub async fn list_scheduled_tasks_for_assistant(deps: &dyn ScheduleToolDependencies) -> Result<Value, String> {
    let tasks: Vec<Value> =
        deps.list().await?.iter().filter(|task| task.bot_id.is_none()).map(assistant_task_summary).collect();
    Ok(json!({ "tasks": tasks, "schedulerEnabled": deps.is_scheduling_enabled().await }))
}

/// Whether the call that runs the tool was cancelled (`signal.aborted`).
pub type ScheduleToolCancelled<'a> = &'a (dyn Fn() -> bool + Send + Sync);

fn throw_if_aborted(cancelled: Option<ScheduleToolCancelled<'_>>) -> Result<(), String> {
    if cancelled.is_some_and(|c| c()) {
        return Err("Scheduled task action was cancelled.".to_owned());
    }
    Ok(())
}

pub struct ScheduleTaskTool {
    access: ScheduleToolAccess,
    deps: Arc<dyn ScheduleToolDependencies>,
}

impl ScheduleTaskTool {
    pub fn new(access: ScheduleToolAccess, deps: Arc<dyn ScheduleToolDependencies>) -> Self {
        Self { access, deps }
    }

    pub fn name(&self) -> &'static str {
        SCHEDULE_TOOL_NAME
    }

    pub async fn execute(&self, args: &Value) -> Result<Value, String> {
        self.execute_cancellable(args, None).await
    }

    /// `execute(toolCallId, params, signal)`: a cancelled call commits nothing.
    pub async fn execute_cancellable(
        &self,
        args: &Value,
        cancelled: Option<ScheduleToolCancelled<'_>>,
    ) -> Result<Value, String> {
        let (default_workspace_id, origin_chat_id, model_selection) = match &self.access {
            ScheduleToolAccess::Standard { default_workspace_id, origin_chat_id, model_selection } => {
                (default_workspace_id.as_deref(), origin_chat_id.as_deref(), model_selection.as_ref())
            }
            ScheduleToolAccess::AssistantAttended { model_selection } => {
                let tools = crate::assistant_tool::assistant_schedule_tools(Some(model_selection), &self.deps)?;
                let create = tools.iter().find(|tool| tool.name() == SCHEDULE_TOOL_NAME);
                return match create {
                    Some(tool) => tool.execute(args, cancelled).await,
                    None => Err("Aiden Assistant automations are not available here.".to_owned()),
                };
            }
        };
        let deps = self.deps.as_ref();
        throw_if_aborted(cancelled)?;
        let action = args.get("action").and_then(Value::as_str);
        if action == Some("list") {
            let tasks: Vec<Value> =
                deps.list().await?.iter().filter(|t| t.bot_id.is_none()).map(task_summary).collect();
            return Ok(json!({ "tasks": tasks }));
        }
        if matches!(action, Some("create" | "update")) {
            let key = prepared_key(args, default_workspace_id, origin_chat_id);
            let prepared = match attached_prepared(&key) {
                Some(prepared) => prepared,
                None => {
                    resolve_standard_schedule_approval(
                        args,
                        model_selection,
                        deps,
                        default_workspace_id,
                        origin_chat_id,
                    )
                    .await?
                }
            };
            throw_if_aborted(cancelled)?;
            // Revalidate mutable inventories after approval. Persistence performs the final
            // revision compare-and-swap for updates.
            standard_scope(deps, &prepared.input).await?;
            if let Some(script) = scheduled_task_script_name(&prepared.input) {
                let workspace = workspace_for(deps, prepared.input.workspace_id.as_deref()).await?;
                let script = required(Some(&script), "script")?;
                deps.validate_script(
                    &script,
                    workspace.map(|w| w.folder_path).as_ref(),
                    prepared.input.script_binding.as_ref(),
                )
                .await?;
            }
            throw_if_aborted(cancelled)?;
            let recommend = action == Some("create")
                && prepared.input.mode == Some(ScheduledTaskMode::Llm)
                && prepared.input.mcp_server_ids.as_ref().is_none_or(Vec::is_empty)
                && param(args, "permission").is_none()
                && recommended_scheduled_permission(prepared.input.prompt.as_deref().unwrap_or(""))
                    == ScheduledTaskPermission::Full;
            let task = deps.save_cancellable(prepared.input, prepared.expected_updated_at, cancelled).await?;
            let mut result = Map::new();
            result.insert("task".into(), task_summary(&task));
            // A link task's link goes to the person from the task's details; the agent never sees it.
            if matches!(task.trigger, Some(ScheduledTaskTrigger::Webhook { .. })) {
                result.insert("status".into(), json!("saved"));
                result.insert("link".into(), json!("person_creates_in_task_details"));
            }
            if recommend {
                result.insert(
                    "permissionRecommendation".into(),
                    json!("This prompt appears to need writes or commands. The task remains read-only; ask the user before changing it to full."),
                );
            }
            return Ok(Value::Object(result));
        }

        let id = required(str_param(args, "id"), "id")?;
        let existing = visible_task(deps, &id).await?.ok_or_else(|| format!("Scheduled task {id} was not found."))?;
        verify_listed_task_identity(&existing, str_param(args, "taskName"))?;
        let expected = required_expected_updated_at(param(args, "expectedUpdatedAt"))?;
        if existing.updated_at != expected {
            return Err("This scheduled task changed. List tasks again before trying again.".to_owned());
        }
        match action {
            Some("pause") => Ok(json!({ "task": task_summary(&deps.pause(&id, Some(expected)).await?) })),
            Some("resume") => Ok(json!({ "task": task_summary(&deps.resume(&id, Some(expected)).await?) })),
            Some("remove") => {
                deps.remove(&id, Some(expected)).await?;
                Ok(json!({ "removed": id }))
            }
            Some("run_now") => Ok(json!({ "run": deps.run_now(&id, Some(expected)).await? })),
            other => Err(format!("Unsupported schedule action: {}.", other.unwrap_or("undefined"))),
        }
    }
}

/// What a turn offers the scheduling tools for (`scheduleTaskToolsForContext`'s context).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScheduleToolContext {
    pub workspace_id: Option<String>,
    /// The ordinary workspace chat the tools run in; tasks created here post into it.
    pub origin_chat_id: Option<String>,
    /// `false` in scheduled generations, so a run can't schedule more runs.
    pub allow_scheduling: Option<bool>,
    pub model_selection: Option<ToolModelSelection>,
}

/// `scheduleTaskToolsForContext` for a standard chat: the `schedule_task` tool, or none in a
/// scheduled generation.
pub fn schedule_task_tools_for_context(
    context: &ScheduleToolContext,
    deps: Arc<dyn ScheduleToolDependencies>,
) -> Vec<ScheduleTaskTool> {
    if context.allow_scheduling == Some(false) {
        return Vec::new();
    }
    vec![ScheduleTaskTool::new(
        ScheduleToolAccess::Standard {
            default_workspace_id: context.workspace_id.clone(),
            origin_chat_id: context.origin_chat_id.clone(),
            model_selection: context.model_selection.clone(),
        },
        deps,
    )]
}
