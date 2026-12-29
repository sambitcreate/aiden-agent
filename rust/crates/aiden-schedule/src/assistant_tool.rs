//! The attended Aiden Assistant half of `main/services/schedule-tool.ts`: the create-only
//! `schedule_task`, `list_scheduled_tasks` and `edit_automation`, with the proposals their
//! approval card shows and persistence then revalidates.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};

use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::cron::next_scheduled_run;
use crate::guard::{
    ASSISTANT_SCHEDULE_EXECUTION_PROFILE, SCHEDULED_TASK_MCP_SERVER_LIMIT, assert_safe_scheduled_prompt,
    recommended_scheduled_permission, validate_scheduled_mcp_server_ids,
};
use crate::tool::{
    CRON_LIMIT, EDIT_AUTOMATION_TOOL_NAME, LIST_SCHEDULED_TASKS_TOOL_NAME, MCP_SERVER_ID_LIMIT, NAME_LIMIT,
    PROMPT_LIMIT, SCHEDULE_TOOL_NAME, ScheduleToolCancelled, ScheduleToolDependencies, TASK_ID_LIMIT, TIMEZONE_LIMIT,
    ToolModelSelection, WORKSPACE_ID_LIMIT, WORKSPACE_NAME_LIMIT, assert_safe_display_text,
    assert_scheduled_mcp_server_bindings_for, assistant_task_summary, bounded, list_scheduled_tasks_for_assistant,
    required, same_string_list, scheduled_mcp_server_binding_for, selected_mcp_servers, tool_trigger,
    validate_model_selection, visible_task,
};
use crate::trigger::{ScheduledTaskTrigger, format_scheduled_task_trigger_label};
use crate::types::{ScheduledMcpServerBinding, ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission};
use crate::tz::{system_timezone, validate_timezone};

const CREATE_KEYS: [&str; 10] =
    ["action", "name", "trigger", "cron", "timezone", "prompt", "workspaceId", "permission", "mcpServerIds", "notify"];
const EDIT_KEYS: [&str; 11] = [
    "id",
    "expectedUpdatedAt",
    "name",
    "cron",
    "timezone",
    "prompt",
    "workspaceId",
    "clearWorkspace",
    "permission",
    "mcpServerIds",
    "notify",
];

/// The part of `AssistantAutomationApprovalDetails` a proposal settles by itself; the project and
/// connector names, the model and the scheduler state are resolved separately.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantProposalDetails {
    pub kind: &'static str,
    pub action: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    pub name: String,
    pub prompt: String,
    pub cron: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when_label: Option<String>,
    pub timezone: String,
    pub next_run_at: i64,
    pub notify: bool,
    pub mode: ScheduledTaskMode,
    pub permission: ScheduledTaskPermission,
    pub workspace_id: Option<String>,
    pub mcp_server_ids: Vec<String>,
}

/// `AssistantScheduleProposal`.
#[derive(Debug, Clone)]
pub struct AssistantScheduleProposal {
    pub input: ScheduledTaskInput,
    pub expected_updated_at: Option<i64>,
    pub details: AssistantProposalDetails,
}

/// The exact servers a proposal names (`resolveAssistantScheduleMcpServers`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssistantMcpScope {
    pub ids: Vec<String>,
    pub names: Vec<String>,
    pub bindings: Vec<ScheduledMcpServerBinding>,
}

// ── Approved connector scope ────────────────────────────────────────────────

type ApprovedMcp = VecDeque<(String, Vec<ScheduledMcpServerBinding>)>;

/// Approval state belongs to the invocation, not the model's arguments: it is kept here, keyed by
/// the exact arguments, so a model can't forge it inside them.
fn approved_mcp() -> &'static Mutex<ApprovedMcp> {
    static APPROVED: OnceLock<Mutex<ApprovedMcp>> = OnceLock::new();
    APPROVED.get_or_init(Mutex::default)
}

const APPROVED_MCP_LIMIT: usize = 64;

/// `attachAssistantScheduleMcpApproval`.
pub fn attach_assistant_schedule_mcp_approval(
    args: &Value,
    bindings: &[ScheduledMcpServerBinding],
) -> Result<(), String> {
    if !args.is_object() {
        return Err("Automation approval arguments are invalid.".to_owned());
    }
    let key = args.to_string();
    let mut approved = approved_mcp().lock().map_err(|_| "Automation approvals are unavailable.".to_owned())?;
    approved.retain(|(k, _)| k != &key);
    approved.push_back((key, bindings.to_vec()));
    while approved.len() > APPROVED_MCP_LIMIT {
        approved.pop_front();
    }
    Ok(())
}

fn approved_mcp_bindings(args: &Value, server_ids: &[String]) -> Result<Vec<ScheduledMcpServerBinding>, String> {
    if server_ids.is_empty() {
        return Ok(Vec::new());
    }
    let key = args.to_string();
    let bindings = approved_mcp()
        .lock()
        .ok()
        .and_then(|approved| approved.iter().find(|(k, _)| k == &key).map(|(_, bindings)| bindings.clone()));
    bindings
        .filter(|b| b.len() == server_ids.len() && b.iter().zip(server_ids).all(|(binding, id)| &binding.id == id))
        .ok_or_else(|| "The exact MCP approval expired before this automation could be saved.".to_owned())
}

// ── Proposals ───────────────────────────────────────────────────────────────

/// A field the model left out; an explicit `null` is a wrong value, as in TS.
fn field<'a>(record: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    record.get(key)
}

fn text_field<'a>(record: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    field(record, key).and_then(Value::as_str)
}

fn optional_bool(record: &Map<String, Value>, key: &str) -> Result<Option<bool>, String> {
    match field(record, key) {
        None => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(format!("{key} must be true or false.")),
    }
}

fn optional_permission(record: &Map<String, Value>) -> Result<Option<ScheduledTaskPermission>, String> {
    match field(record, "permission") {
        None => Ok(None),
        Some(value) => match value.as_str() {
            Some("read-only") => Ok(Some(ScheduledTaskPermission::ReadOnly)),
            Some("full") => Ok(Some(ScheduledTaskPermission::Full)),
            _ => Err("permission must be read-only or full.".to_owned()),
        },
    }
}

fn mcp_ids(record: &Map<String, Value>) -> Result<Option<Vec<String>>, String> {
    let Some(value) = field(record, "mcpServerIds") else {
        return Ok(None);
    };
    let Some(list) = value.as_array() else {
        return Err(format!("Scheduled tasks may use at most {SCHEDULED_TASK_MCP_SERVER_LIMIT} MCP servers."));
    };
    let ids = list
        .iter()
        .map(|id| id.as_str().map(str::to_owned))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| "Scheduled task MCP server IDs must be strings.".to_owned())?;
    validate_scheduled_mcp_server_ids(Some(&ids))
}

/// `prepareAssistantScheduleProposal`: normalizes the proposal before approval and before save, so
/// the approved and the persisted fields stay aligned.
pub fn prepare_assistant_schedule_proposal(value: &Value, from_ms: i64) -> Result<AssistantScheduleProposal, String> {
    prepare_proposal(value, from_ms, system_timezone)
}

fn prepare_proposal(
    value: &Value,
    from_ms: i64,
    device_timezone: impl FnOnce() -> String,
) -> Result<AssistantScheduleProposal, String> {
    let record = value.as_object().ok_or_else(|| "Scheduled task arguments must be an object.".to_owned())?;
    if text_field(record, "action") != Some("create") {
        return Err("Aiden can only prepare new scheduled tasks here.".to_owned());
    }
    if let Some(unexpected) = record.keys().find(|key| !CREATE_KEYS.contains(&key.as_str())) {
        return Err(format!("Aiden cannot set scheduled task field \"{unexpected}\"."));
    }
    let notify = optional_bool(record, "notify")?;
    let requested_permission = optional_permission(record)?;
    let mcp_server_ids = mcp_ids(record)?.unwrap_or_default();
    let name = bounded(required(text_field(record, "name"), "name")?, "name", NAME_LIMIT)?;
    let prompt = bounded(required(text_field(record, "prompt"), "prompt")?, "prompt", PROMPT_LIMIT)?;
    let trigger = tool_trigger(field(record, "trigger"), true)?;
    let cron = if trigger.is_some() {
        String::new()
    } else {
        bounded(required(text_field(record, "cron"), "cron")?, "cron", CRON_LIMIT)?
    };
    let requested_timezone = text_field(record, "timezone").map_or_else(device_timezone, |tz| tz.trim().to_owned());
    let timezone = validate_timezone(&bounded(requested_timezone, "timezone", TIMEZONE_LIMIT)?)?;
    assert_safe_display_text(&name, "Task name", false)?;
    assert_safe_display_text(&prompt, "Task prompt", true)?;
    assert_safe_display_text(&cron, "Cron schedule", false)?;
    assert_safe_display_text(&timezone, "Timezone", false)?;
    assert_safe_scheduled_prompt(&prompt)?;
    let workspace_id = match field(record, "workspaceId") {
        None => None,
        Some(value) => Some(bounded(required(value.as_str(), "workspaceId")?, "workspaceId", WORKSPACE_ID_LIMIT)?),
    };
    if let Some(id) = &workspace_id {
        assert_safe_display_text(id, "Project ID", false)?;
        if !mcp_server_ids.is_empty() {
            return Err("Aiden automations must choose either one project or MCP servers, not both. Create separate automations for local project work and external-service access.".to_owned());
        }
    }
    let full = !mcp_server_ids.is_empty()
        || requested_permission.unwrap_or_else(|| recommended_scheduled_permission(&prompt))
            == ScheduledTaskPermission::Full;
    if full && workspace_id.is_none() && mcp_server_ids.is_empty() {
        return Err(
            "Full access requires an exact project ID or approved MCP server from the listing tools.".to_owned()
        );
    }
    let permission = if full { ScheduledTaskPermission::Full } else { ScheduledTaskPermission::ReadOnly };
    let notify = notify != Some(false);
    // A trigger task has no next run: it runs when its watch or link fires.
    let next_run_at = if trigger.is_some() { 0 } else { next_scheduled_run(&cron, &timezone, from_ms)? };
    Ok(AssistantScheduleProposal {
        details: AssistantProposalDetails {
            kind: "assistant-automation",
            action: "create",
            task_id: None,
            enabled: None,
            name: name.clone(),
            prompt: prompt.clone(),
            cron: cron.clone(),
            when_label: trigger.as_ref().map(format_scheduled_task_trigger_label),
            timezone: timezone.clone(),
            next_run_at,
            notify,
            mode: ScheduledTaskMode::Llm,
            permission,
            workspace_id: workspace_id.clone(),
            mcp_server_ids: mcp_server_ids.clone(),
        },
        input: ScheduledTaskInput {
            name,
            cron,
            trigger: trigger.map(Some),
            timezone: Some(timezone),
            mode: Some(ScheduledTaskMode::Llm),
            prompt: Some(prompt),
            workspace_id,
            permission: Some(permission),
            mcp_server_ids: Some(mcp_server_ids),
            execution_profile: Some(ASSISTANT_SCHEDULE_EXECUTION_PROFILE.to_owned()),
            notify: Some(notify),
            enabled: Some(true),
            ..ScheduledTaskInput::default()
        },
        expected_updated_at: None,
    })
}

/// The proposal as create arguments again, with every default filled in.
fn canonical_arguments(proposal: &AssistantScheduleProposal) -> Map<String, Value> {
    let input = &proposal.input;
    let mut map = Map::new();
    map.insert("action".into(), json!("create"));
    map.insert("name".into(), json!(input.name));
    match input.trigger.as_ref().and_then(Option::as_ref) {
        Some(trigger) => map.insert("trigger".into(), json!(trigger)),
        None => map.insert("cron".into(), json!(input.cron)),
    };
    map.insert("timezone".into(), json!(input.timezone));
    map.insert("prompt".into(), json!(input.prompt));
    if let Some(id) = &input.workspace_id {
        map.insert("workspaceId".into(), json!(id));
    }
    map.insert("permission".into(), json!(input.permission));
    map.insert("mcpServerIds".into(), json!(input.mcp_server_ids));
    map.insert("notify".into(), json!(input.notify));
    map
}

/// `canonicalizeAssistantScheduleToolArguments` (`prepareArguments`): runs once before approval
/// and execution, so both receive the same arguments even if device settings change meanwhile.
pub fn canonicalize_assistant_schedule_tool_arguments(value: &Value, from_ms: i64) -> Result<Value, String> {
    canonicalize_assistant_schedule_tool_arguments_in(value, from_ms, system_timezone)
}

/// [`canonicalize_assistant_schedule_tool_arguments`] with the device timezone supplied.
pub fn canonicalize_assistant_schedule_tool_arguments_in(
    value: &Value,
    from_ms: i64,
    device_timezone: impl FnOnce() -> String,
) -> Result<Value, String> {
    prepare_proposal(value, from_ms, device_timezone).map(|proposal| Value::Object(canonical_arguments(&proposal)))
}

/// `repairAssistantScheduleMcpTarget`: an attended model may put an exact enabled MCP server id
/// into the project-only `workspaceId`. Repaired only when no project has that id and no other
/// connector was asked for; the card and the saved task then both use the corrected scope.
pub async fn repair_assistant_schedule_mcp_target(
    value: &Value,
    deps: &dyn ScheduleToolDependencies,
) -> Result<AssistantScheduleProposal, String> {
    let from_ms = deps.now_ms();
    let proposal = prepare_assistant_schedule_proposal(value, from_ms)?;
    let Some(target) = proposal.input.workspace_id.clone() else {
        return Ok(proposal);
    };
    if deps.get_workspace(&target).await.is_some()
        || !deps.list_mcp_servers().await.iter().any(|server| server.id == target && server.enabled)
    {
        return Ok(proposal);
    }
    let mut args = canonical_arguments(&proposal);
    args.remove("workspaceId");
    args.insert("permission".into(), json!("full"));
    args.insert("mcpServerIds".into(), json!([target]));
    prepare_assistant_schedule_proposal(&Value::Object(args), from_ms)
}

/// `prepareAssistantEditAutomationProposal`: resolves a sparse edit against one exact
/// Assistant-created revision, so omitted fields can't reset the automation.
pub async fn prepare_assistant_edit_automation_proposal(
    value: &Value,
    deps: &dyn ScheduleToolDependencies,
    from_ms: i64,
) -> Result<AssistantScheduleProposal, String> {
    let record = value.as_object().ok_or_else(|| "Automation edit arguments must be an object.".to_owned())?;
    if let Some(unexpected) = record.keys().find(|key| !EDIT_KEYS.contains(&key.as_str())) {
        return Err(format!("Aiden cannot edit automation field \"{unexpected}\"."));
    }
    let id = bounded(required(text_field(record, "id"), "id")?, "id", TASK_ID_LIMIT)?;
    assert_safe_display_text(&id, "Task ID", false)?;
    let expected = field(record, "expectedUpdatedAt")
        .and_then(Value::as_f64)
        .filter(|revision| *revision >= 0.0)
        .ok_or_else(|| "expectedUpdatedAt is required and must come from list_scheduled_tasks.".to_owned())?;
    if !record.keys().any(|key| key != "id" && key != "expectedUpdatedAt") {
        return Err("Include at least one automation field to change.".to_owned());
    }
    let clear_workspace = optional_bool(record, "clearWorkspace")? == Some(true);
    if clear_workspace && record.contains_key("workspaceId") {
        return Err("Use either workspaceId or clearWorkspace, not both.".to_owned());
    }
    let notify = optional_bool(record, "notify")?;
    let permission = optional_permission(record)?;

    let existing = visible_task(deps, &id).await?.ok_or_else(|| format!("Scheduled task {id} was not found."))?;
    #[allow(clippy::cast_precision_loss, clippy::float_cmp, reason = "revisions compare as JS numbers")]
    if existing.updated_at as f64 != expected {
        return Err(
            "This automation changed since Aiden listed it. Call list_scheduled_tasks again before editing.".to_owned()
        );
    }
    if existing.mode != ScheduledTaskMode::Llm
        || existing.execution_profile.as_deref() != Some(ASSISTANT_SCHEDULE_EXECUTION_PROFILE)
    {
        return Err("Aiden can edit only automations previously created with Aiden Assistant.".to_owned());
    }

    let merged_text = |key: &str, current: Option<&str>| match field(record, key) {
        None => current.map(str::to_owned).ok_or_else(|| format!("Existing automation has no {key}.")),
        Some(value) => required(value.as_str(), key),
    };
    let workspace_id = match field(record, "workspaceId") {
        _ if clear_workspace => None,
        None => existing.workspace_id.clone(),
        Some(value) => Some(required(value.as_str(), "workspaceId")?),
    };
    let servers = match mcp_ids(record)? {
        Some(ids) => ids,
        None => existing.mcp_server_ids.clone().unwrap_or_default(),
    };
    let mut args = Map::new();
    args.insert("action".into(), json!("create"));
    args.insert("name".into(), json!(merged_text("name", Some(&existing.name))?));
    args.insert("cron".into(), json!(merged_text("cron", Some(&existing.cron))?));
    args.insert("timezone".into(), json!(merged_text("timezone", Some(&existing.timezone))?));
    args.insert("prompt".into(), json!(merged_text("prompt", existing.prompt.as_deref())?));
    if let Some(id) = workspace_id {
        args.insert("workspaceId".into(), json!(id));
    }
    args.insert("permission".into(), json!(permission.unwrap_or(existing.permission)));
    args.insert("mcpServerIds".into(), json!(servers));
    args.insert("notify".into(), json!(notify.unwrap_or(existing.notify)));
    let mut merged = prepare_assistant_schedule_proposal(&Value::Object(args), from_ms)?;

    let input = &mut merged.input;
    let unchanged = input.name == existing.name
        && input.cron == existing.cron
        && input.timezone.as_deref() == Some(existing.timezone.as_str())
        && input.prompt == existing.prompt
        && input.workspace_id == existing.workspace_id
        && input.permission == Some(existing.permission)
        && same_string_list(existing.mcp_server_ids.as_deref(), input.mcp_server_ids.as_deref().unwrap_or_default())
        && input.notify == Some(existing.notify);
    if unchanged {
        return Err("The requested values already match this automation.".to_owned());
    }
    input.id = Some(existing.id.clone());
    input.enabled = Some(existing.enabled);
    input.provider_id = existing.provider_id;
    input.model = existing.model;
    merged.expected_updated_at = Some(existing.updated_at);
    merged.details.action = "edit";
    merged.details.task_id = Some(existing.id);
    merged.details.enabled = Some(existing.enabled);
    Ok(merged)
}

/// `summarizeEditAutomationToolCall`.
pub fn summarize_edit_automation_tool_call(value: &Value) -> String {
    if !value.is_object() {
        return "Edit an automation".to_owned();
    }
    let id = value.get("id").and_then(Value::as_str).map(str::trim).filter(|id| !id.is_empty());
    format!("Edit scheduled task {}", id.unwrap_or("?"))
}

/// `resolveAssistantScheduleProject`: the trusted `(id, name)` of the proposal's project.
pub async fn resolve_assistant_schedule_project(
    proposal: &AssistantScheduleProposal,
    deps: &dyn ScheduleToolDependencies,
) -> Result<Option<(String, String)>, String> {
    let Some(id) = proposal.input.workspace_id.as_deref() else {
        return Ok(None);
    };
    let workspace = deps.get_workspace(id).await.ok_or_else(|| {
        format!("Project id \"{id}\" was not returned by list_projects. workspaceId accepts project ids only; never put an MCP server id there. For an external service, use exact ids returned by list_mcp_servers in mcpServerIds. If list_mcp_servers returned no_enabled_servers, do not retry; tell the user to connect one.")
    })?;
    if workspace.folder_path.as_os_str().is_empty() {
        return Err("The selected project does not have a folder for this automation.".to_owned());
    }
    let name = bounded(required(Some(&workspace.name), "Project name")?, "Project name", WORKSPACE_NAME_LIMIT)?;
    assert_safe_display_text(&name, "Project name", false)?;
    Ok(Some((workspace.id, name)))
}

/// `resolveAssistantScheduleMcpServers`: the exact servers, checked against what was approved.
pub async fn resolve_assistant_schedule_mcp_servers(
    proposal: &AssistantScheduleProposal,
    deps: &dyn ScheduleToolDependencies,
    expected: Option<&[ScheduledMcpServerBinding]>,
) -> Result<AssistantMcpScope, String> {
    let ids = proposal.input.mcp_server_ids.clone().unwrap_or_default();
    if ids.is_empty() {
        return Ok(AssistantMcpScope::default());
    }
    let (servers, names): (Vec<_>, Vec<_>) = selected_mcp_servers(deps, &ids).await?.into_iter().unzip();
    if let Some(expected) = expected {
        assert_scheduled_mcp_server_bindings_for(&servers, expected)?;
    }
    Ok(AssistantMcpScope { ids, names, bindings: servers.iter().map(scheduled_mcp_server_binding_for).collect() })
}

// ── The tools ───────────────────────────────────────────────────────────────

/// One of the attended Assistant's scheduling tools.
#[derive(Clone)]
pub enum AssistantScheduleTool {
    List { deps: Arc<dyn ScheduleToolDependencies> },
    Create { model: ToolModelSelection, deps: Arc<dyn ScheduleToolDependencies> },
    Edit { model: ToolModelSelection, deps: Arc<dyn ScheduleToolDependencies> },
}

/// `validateAssistantScheduleModelSelection`: unlike a standard task, the fingerprint is required.
fn approved_model(selection: &ToolModelSelection) -> Result<ToolModelSelection, String> {
    let valid = selection
        .provider_fingerprint
        .as_deref()
        .is_some_and(|f| f.len() == 64 && f.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    let selection = validate_model_selection(selection)?;
    if valid { Ok(selection) } else { Err("Provider fingerprint is invalid.".to_owned()) }
}

/// `scheduleTaskToolsForContext` in `assistant-attended` mode: list, create and edit.
pub fn assistant_schedule_tools(
    model: Option<&ToolModelSelection>,
    deps: &Arc<dyn ScheduleToolDependencies>,
) -> Result<Vec<AssistantScheduleTool>, String> {
    let model = model
        .ok_or_else(|| "Assistant scheduling requires an exact provider and model selection.".to_owned())
        .and_then(approved_model)?;
    Ok(vec![
        AssistantScheduleTool::List { deps: Arc::clone(deps) },
        AssistantScheduleTool::Create { model: model.clone(), deps: Arc::clone(deps) },
        AssistantScheduleTool::Edit { model, deps: Arc::clone(deps) },
    ])
}

fn aborted(cancelled: Option<ScheduleToolCancelled<'_>>, message: &str) -> Result<(), String> {
    if cancelled.is_some_and(|c| c()) { Err(message.to_owned()) } else { Ok(()) }
}

impl AssistantScheduleTool {
    pub fn name(&self) -> &'static str {
        match self {
            Self::List { .. } => LIST_SCHEDULED_TASKS_TOOL_NAME,
            Self::Create { .. } => SCHEDULE_TOOL_NAME,
            Self::Edit { .. } => EDIT_AUTOMATION_TOOL_NAME,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::List { .. } | Self::Create { .. } => "Scheduled Tasks",
            Self::Edit { .. } => "Edit Automation",
        }
    }

    pub fn description(&self) -> &'static str {
        match self {
            Self::List { .. } => {
                "List saved automations with redacted metadata, exact IDs, editability, and updatedAt revisions. Call with exactly {}. Use an editable task's exact id and updatedAt with edit_automation. This tool does not mutate tasks."
            }
            Self::Create { .. } => {
                "Propose one new LLM automation. action, name, prompt and either cron or trigger (a URL watch or a link; never a script) are required. Creation always pauses for explicit confirmation. Full access requires an exact project ID from list_projects or exact enabled server IDs from list_mcp_servers. MCP-enabled automations run with Full access. Listing, scripts, run-now, pause, resume, and delete are unavailable."
            }
            Self::Edit { .. } => {
                "Edit one existing Aiden-created LLM automation. First call list_scheduled_tasks, then pass its exact id and updatedAt as expectedUpdatedAt. Include only fields that should change; omitted fields are preserved. Every edit pauses for explicit confirmation."
            }
        }
    }

    pub fn parameters(&self) -> Value {
        let text = |description: &str| json!({ "type": "string", "description": description });
        let flag = |description: &str| json!({ "type": "boolean", "description": description });
        let permission = |description: &str| {
            json!({
                "anyOf": [{ "type": "string", "const": "read-only" }, { "type": "string", "const": "full" }],
                "description": description
            })
        };
        let servers = |description: &str| {
            json!({
                "type": "array",
                "maxItems": SCHEDULED_TASK_MCP_SERVER_LIMIT,
                "description": description,
                "items": {
                    "type": "string",
                    "maxLength": MCP_SERVER_ID_LIMIT,
                    "description": "Exact enabled MCP server ID from list_mcp_servers."
                }
            })
        };
        match self {
            Self::List { .. } => json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            Self::Create { .. } => json!({
                "type": "object",
                "description": "Propose one approval-gated automation. action, name, prompt and either cron or trigger are required.",
                "additionalProperties": false,
                "required": ["action", "name", "prompt"],
                "properties": {
                    "action": { "type": "string", "const": "create" },
                    "name": text("Required task name."),
                    "cron": text("Five- or six-part cron expression, required unless trigger is set. For every day at 9 AM use \"0 9 * * *\". The field name is cron, not schedule."),
                    "prompt": text("Required automation instruction."),
                    "timezone": text("IANA timezone. Defaults to the device timezone."),
                    "workspaceId": text("Exact project ID from list_projects. Required for Full project access and optional for project-scoped read-only work."),
                    "permission": permission("Defaults to read-only. Use Full only when the task must edit files, run commands, or call MCP tools."),
                    "mcpServerIds": servers("Exact MCP servers this automation may call unattended. Any non-empty list requires Full access."),
                    "notify": flag("Show a desktop notification after non-silent runs."),
                    "trigger": {
                        "type": "object",
                        "description": "Create only, instead of cron: run when something happens. Watch: {kind:\"watch\", source:{type:\"url\", url} or {type:\"script\", script}, everyMinutes 5-1440}; the task runs only when the page changes or the script prints something. Link: {kind:\"webhook\", gapMinutes 1-60, optional filters [{path, equals}], dedupePath, includeFields, signatureHeader}; the person creates the private link later from the task's details and you never see it, so tell them to do that. A task that runs when a connected app (Mail, Calendar) has news is set up by the person in the task editor, not here. What happened reaches the run as data."
                    }
                }
            }),
            Self::Edit { .. } => json!({
                "type": "object",
                "description": "Edit one exact automation revision. id and expectedUpdatedAt are required, plus at least one field to change.",
                "additionalProperties": false,
                "required": ["id", "expectedUpdatedAt"],
                "properties": {
                    "id": { "type": "string", "maxLength": TASK_ID_LIMIT, "description": "Exact editable task ID from list_scheduled_tasks." },
                    "expectedUpdatedAt": { "type": "number", "description": "Exact updatedAt revision from the same list_scheduled_tasks result. Prevents stale overwrites." },
                    "name": text("Replacement task name."),
                    "cron": text("Replacement five- or six-part cron expression. For every day at 9 AM use \"0 9 * * *\"."),
                    "timezone": text("Replacement IANA timezone."),
                    "prompt": text("Replacement automation instruction."),
                    "workspaceId": text("Replacement exact project ID from list_projects. Omit to preserve the current project."),
                    "clearWorkspace": flag("Set true to remove the current project. Do not combine with workspaceId."),
                    "permission": permission("Replacement access level. Omit to preserve current access."),
                    "mcpServerIds": servers("Replacement exact MCP scope. Pass [] to remove MCP access; omit to preserve it."),
                    "notify": flag("Replacement desktop notification preference.")
                }
            }),
        }
    }

    /// `execute(toolCallId, params, signal)`: a cancelled call saves nothing.
    pub async fn execute(&self, args: &Value, cancelled: Option<ScheduleToolCancelled<'_>>) -> Result<Value, String> {
        match self {
            Self::List { deps } => {
                if args.as_object().is_none_or(|args| !args.is_empty()) {
                    return Err("list_scheduled_tasks does not accept arguments.".to_owned());
                }
                list_scheduled_tasks_for_assistant(deps.as_ref()).await
            }
            Self::Create { model, deps } => {
                let proposal = repair_assistant_schedule_mcp_target(args, deps.as_ref()).await?;
                save_proposal(args, proposal, model, deps.as_ref(), cancelled, "Scheduled task creation was cancelled.")
                    .await
            }
            Self::Edit { model, deps } => {
                let proposal = prepare_assistant_edit_automation_proposal(args, deps.as_ref(), deps.now_ms()).await?;
                save_proposal(args, proposal, model, deps.as_ref(), cancelled, "Automation edit was cancelled.").await
            }
        }
    }
}

/// The approved proposal, revalidated against the live project and connectors, then saved.
async fn save_proposal(
    args: &Value,
    proposal: AssistantScheduleProposal,
    model: &ToolModelSelection,
    deps: &dyn ScheduleToolDependencies,
    cancelled: Option<ScheduleToolCancelled<'_>>,
    cancelled_message: &str,
) -> Result<Value, String> {
    let bindings = approved_mcp_bindings(args, proposal.input.mcp_server_ids.as_deref().unwrap_or_default())?;
    aborted(cancelled, cancelled_message)?;
    resolve_assistant_schedule_project(&proposal, deps).await?;
    resolve_assistant_schedule_mcp_servers(&proposal, deps, Some(&bindings)).await?;
    aborted(cancelled, cancelled_message)?;
    let scheduler_enabled = deps.is_scheduling_enabled().await;
    aborted(cancelled, cancelled_message)?;
    let input = ScheduledTaskInput {
        provider_id: Some(model.provider_id.clone()),
        model: Some(model.model.clone()),
        provider_fingerprint: model.provider_fingerprint.clone(),
        mcp_server_bindings: Some(bindings),
        ..proposal.input
    };
    let verb = if proposal.expected_updated_at.is_some() { "updated" } else { "saved" };
    let task = deps.save_cancellable(input, proposal.expected_updated_at, cancelled).await?;
    let status = match (scheduler_enabled, task.enabled) {
        (false, _) => format!("{verb}_but_scheduling_off"),
        (true, true) => verb.to_owned(),
        (true, false) => format!("{verb}_but_inactive"),
    };
    let mut result = Map::new();
    result.insert("task".into(), assistant_task_summary(&task));
    result.insert("schedulerEnabled".into(), json!(scheduler_enabled));
    result.insert("status".into(), json!(status));
    // A link task's link goes to the person from the task's details; the agent never sees it.
    if verb == "saved" && matches!(task.trigger, Some(ScheduledTaskTrigger::Webhook { .. })) {
        result.insert("link".into(), json!("person_creates_in_task_details"));
    }
    Ok(Value::Object(result))
}
