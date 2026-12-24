//! Desktop host bridge for `P1-SCHEDULE-UI` (`UI-21` #1084 + `UI-22` #1130):
//! - Real QuickJS dry-run (`scheduled_test_codemode`)
//! - Connected global MCP push event discovery (`scheduled_list_mcp_events`)
//! - Quiet hours & daily notification cap persistence (`scheduled_save_notification_settings`)
//! - `keepAwakeForBotRoutines` persistence
//! - Scheduled tasks → Bot routines listing, Run now, Pause/Resume, and Open Bot
//! - Bot Advanced `Turn on Scheduled tasks` and Bot Routine `Fix with Aiden`.

use std::collections::HashMap;
use std::sync::Arc;

use aiden_feature_scheduled::host::{ScheduledBotRoutineItem, ScheduledSettingsHost};
use aiden_json::{Object, Value as AidenValue};
use aiden_schedule::codemode::{
    CodemodeToolDescriptor, ScheduledCodemodeToolExecutor, ScheduledCodemodeToolOutcome, TestCodemodeCheckOptions,
    test_scheduled_codemode_check,
};
use aiden_schedule::mcp_push::{McpPushEventDescriptor, McpPushRpcPort, list_mcp_push_events};
use aiden_schedule::trigger::ScheduledTaskCodemodeTestResult;
use aiden_schedule::types::{ScheduledTaskPermission, ScheduledTaskQuietHours};
use async_trait::async_trait;

use crate::app::App;
use crate::scheduled_ext::QuickJsScheduledCodemodeSandbox;

struct DryRunToolExecutor;

#[async_trait]
impl ScheduledCodemodeToolExecutor for DryRunToolExecutor {
    async fn execute(&self, tool_name: &str, _args: serde_json::Value) -> Result<ScheduledCodemodeToolOutcome, String> {
        Err(format!("Tool \"{tool_name}\" is not connected in dry-run preview."))
    }
}

/// Execute a zero-token QuickJS codemode dry-run from the Schedule Editor (**Test check**).
pub fn test_codemode_for_editor(
    app: &App,
    code: &str,
    args: Option<&serde_json::Value>,
    permission: ScheduledTaskPermission,
    workspace_id: Option<&str>,
    mcp_server_ids: Option<&[String]>,
) -> Result<ScheduledTaskCodemodeTestResult, String> {
    let mut tools: Vec<CodemodeToolDescriptor> = Vec::new();
    let allowed_servers = mcp_server_ids.unwrap_or(&[]);
    if permission == ScheduledTaskPermission::Full && workspace_id.is_none() && !allowed_servers.is_empty() {
        for server in app.services.mcp.configured_servers() {
            if server.enabled && !server.is_workspace_only() && allowed_servers.iter().any(|id| id == &server.id) {
                tools.push(CodemodeToolDescriptor {
                    name: format!("mcp_{}_call", server.id),
                    description: format!("MCP server {}", server.name),
                    parameters: serde_json::json!({ "type": "object" }),
                    read_only: false,
                });
            }
        }
    }
    let opts = TestCodemodeCheckOptions {
        code: code.to_owned(),
        args: args.cloned(),
        tools,
        timeout_ms: Some(aiden_schedule::codemode::SCHEDULED_CODEMODE_DEFAULT_TIMEOUT_MS),
        max_tool_calls: Some(aiden_schedule::codemode::SCHEDULED_CODEMODE_MAX_TOOL_CALLS),
        memory_limit_bytes: Some(aiden_schedule::codemode::SCHEDULED_CODEMODE_DEFAULT_MEMORY_BYTES),
    };
    let sandbox = QuickJsScheduledCodemodeSandbox;
    let executor: Arc<dyn ScheduledCodemodeToolExecutor> = Arc::new(DryRunToolExecutor);
    Ok(app.scheduled.run_async(test_scheduled_codemode_check(&sandbox, executor, opts)))
}

struct DesktopMcpPushRpc {
    client: Arc<aiden_mcp::rpc::McpClient>,
}

#[async_trait]
impl McpPushRpcPort for DesktopMcpPushRpc {
    async fn request(&self, method: &str, params: serde_json::Value) -> Result<serde_json::Value, String> {
        let aiden_params = aiden_json::parse(&params.to_string()).unwrap_or(AidenValue::Null);
        let reply = self.client.request(method, Some(aiden_params), None).await.map_err(|e| e.to_string())?;
        serde_json::from_str(&aiden_json::to_string(&reply)).map_err(|e| e.to_string())
    }
}

/// Discover advertised push events from an already-connected global MCP server (preserves B-18 M1).
pub fn list_mcp_events_for_editor(app: &App, server_id: &str) -> Result<Vec<McpPushEventDescriptor>, String> {
    let trimmed = server_id.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let Some(server) = app.services.mcp.configured_servers().into_iter().find(|s| s.id == trimmed) else {
        return Err(format!("MCP server \"{trimmed}\" is not configured."));
    };
    if server.is_workspace_only() {
        return Err("Workspace-only MCP servers cannot be used for scheduled MCP event triggers.".to_owned());
    }
    if !server.enabled {
        return Err(format!("MCP server \"{}\" is disabled.", server.name));
    }
    let Some(client) = app.services.mcp.live_client_if_connected(trimmed) else {
        return Ok(Vec::new());
    };
    let rpc = DesktopMcpPushRpc { client };
    app.scheduled.run_async(list_mcp_push_events(&rpc, trimmed))
}

/// Persist quiet hours and daily notification cap to `settings.json` and update desktop view state.
pub fn save_notification_settings(
    app: &mut App,
    quiet_hours: Option<ScheduledTaskQuietHours>,
    daily_limit: u32,
) -> Result<(), String> {
    let mut patch = Object::new();
    if let Some(qh) = &quiet_hours {
        let mut obj = Object::new();
        obj.insert("enabled", qh.enabled.into());
        obj.insert("start", qh.start.as_str().into());
        obj.insert("end", qh.end.as_str().into());
        patch.insert("scheduledQuietHours", AidenValue::Object(obj));
    }
    patch.insert("scheduledDailyNotificationLimit", AidenValue::from(f64::from(daily_limit)));
    app.services.stores.patch_settings(patch).map_err(|e| e.to_string())?;
    app.scheduled.settings_state.settings.quiet_hours = quiet_hours.clone();
    app.scheduled.settings_state.settings.daily_notification_limit = Some(daily_limit);
    if let Some(settings) = app.scheduled.view_state.settings.as_mut() {
        settings.quiet_hours = quiet_hours;
        settings.daily_notification_limit = Some(daily_limit);
    }
    Ok(())
}

/// Persist `keepAwakeForBotRoutines` (`UI-22`, PR #1130) to `settings.json`.
pub fn set_keep_awake_for_bot_routines(app: &mut App, enabled: bool) {
    let mut patch = Object::new();
    patch.insert("keepAwakeForBotRoutines", AidenValue::Bool(enabled));
    match app.services.stores.patch_settings(patch) {
        Ok(()) => {
            app.scheduled.settings_state.settings.keep_awake_for_bot_routines = enabled;
            if let Some(s) = app.scheduled.view_state.settings.as_mut() {
                s.keep_awake_for_bot_routines = enabled;
            }
            app.keep_awake.refresh();
        }
        Err(err) => app.toast_error_now(&err.to_string(), None),
    }
}

/// Collect all Bot routines from `ScheduleStore` for Scheduled tasks → Bot routines (`UI-22`).
pub fn collect_bot_routines_for_scheduled_view(app: &App) -> Vec<ScheduledBotRoutineItem> {
    let bot_names: HashMap<String, String> =
        app.services.bots.list_bots().unwrap_or_default().into_iter().map(|b| (b.id, b.name)).collect();
    let tasks = app.scheduled.run_async(app.scheduled.schedule_store.list());
    let mut items = Vec::new();
    for task in tasks {
        let Some(bot_id) = task.bot_id.as_deref() else { continue };
        let Some(schedule) = task.routine_schedule.as_ref() else { continue };
        let bot_name = bot_names.get(bot_id).cloned().unwrap_or_else(|| "Bot".to_owned());
        let label = format_bot_routine_schedule_label(schedule);
        items.push(ScheduledBotRoutineItem {
            bot_id: bot_id.to_owned(),
            bot_name,
            routine_id: task.id,
            name: task.name,
            label,
            enabled: task.enabled,
            last_error: task.last_error,
            pending_fire_count: 0,
            overdue_since: None,
        });
    }
    items
}

fn format_bot_routine_schedule_label(schedule: &aiden_schedule::types::BotRoutineSchedule) -> String {
    match schedule {
        aiden_schedule::types::BotRoutineSchedule::Daily { time } => format!("Every day at {time}"),
        aiden_schedule::types::BotRoutineSchedule::Weekly { days, time } => {
            format!("Weekly ({}d) at {time}", days.len())
        }
        aiden_schedule::types::BotRoutineSchedule::Once { date, time } => format!("Once on {date} at {time}"),
        aiden_schedule::types::BotRoutineSchedule::Monthly { day, time } => format!("Day {day} at {time}"),
    }
}

/// Run a Bot routine now from Scheduled tasks → Bot routines.
pub fn run_bot_routine_from_scheduled_view(app: &mut App, bot_id: String, routine_id: String) {
    app.scheduled.view_state.busy_routine_id = Some(routine_id.clone());
    app.services.bots.run_skipped_async(&bot_id, routine_id);
    app.scheduled.view_state.busy_routine_id = None;
}

/// Pause or resume a Bot routine from Scheduled tasks → Bot routines.
pub fn toggle_bot_routine_from_scheduled_view(app: &mut App, bot_id: String, routine_id: String, enabled: bool) {
    let updated_at = app.scheduled.run_async(app.scheduled.schedule_store.get(&routine_id)).map_or(0, |t| t.updated_at);
    app.services.bots.set_routine_enabled_async(&bot_id, routine_id.clone(), updated_at, enabled);
    if let Some(item) = app.scheduled.view_state.bot_routines.iter_mut().find(|r| r.routine_id == routine_id) {
        item.enabled = enabled;
    }
}

/// Open the owning Bot chat route from Scheduled tasks → Bot routines.
pub fn open_bot_from_scheduled_view(app: &mut App, bot_id: String) {
    app.navigate(aiden_shell_core::route::Route::parse(&format!("/bots/{bot_id}")));
}

/// Enable global Scheduled tasks from Bot Settings → Advanced (**Turn on Scheduled tasks**, `UI-22`).
pub fn enable_global_schedules_from_bot_settings(app: &mut App) {
    ScheduledSettingsHost::scheduled_settings_set_enabled(app, true);
    app.bots_ui.advanced.global_schedules_enabled = app.scheduled.settings_state.settings.enabled;
    app.bots_ui.advanced.enabling_schedules = false;
    app.toast_now(aiden_ui::toast::ToastKind::Success, "Scheduled tasks turned on", None);
}

/// Open a new chat prefilled with the repair prompt for a failed Bot routine (**Fix with Aiden**).
pub fn fix_bot_routine_with_aiden(app: &mut App, routine_id: &str) {
    let bot_name = app.bots_ui.advanced.display_name().to_owned();
    if let Some(routine) = app.bots_ui.routines.iter().find(|r| r.id == routine_id).cloned() {
        let prompt = aiden_feature_scheduled::notification_settings::build_fix_bot_routine_prompt(
            &bot_name,
            &routine.name,
            &routine.prompt,
            routine.last_error.as_deref(),
        );
        App::new_chat(app, None);
        app.composer.edit = rune::TextEdit::new(&prompt);
    }
}
