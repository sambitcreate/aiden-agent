//! Real tool building, cron precheck runner (`B1`), codemode watch runner (`B2`),
//! dry-run Test check (`M9`), and standard `schedule_task` parameter schema (`M12`) for desktop.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_agent_core::{AgentTool, CancelSignal, SpecTool, ToolUpdates};
use aiden_chat_orchestration::mcp::McpManager;
use aiden_config::stores::PortableConfigStores;
use aiden_core::{Clock, SystemClock};
use aiden_json::{Object as AidenObject, Value as AidenValue};
use aiden_schedule::application::AppTestCodemodeInput;
use aiden_schedule::codemode::{
    ScheduledCodemodeOutcome, ScheduledCodemodeRunOptions, ScheduledCodemodeToolDef, ScheduledCodemodeToolExecutor,
    ScheduledCodemodeToolOutcome, is_forbidden_scheduled_tool, run_scheduled_codemode_check,
    test_scheduled_codemode_check,
};
use aiden_schedule::precheck::{PrecheckRunnerPort, PrecheckStateStore};
use aiden_schedule::store::{RuntimePatch, ScheduleStore};
use aiden_schedule::trigger::{ScheduledTaskCodemodeTestResult, ScheduledTaskTrigger, ScheduledTaskWatchSource};
use aiden_schedule::types::{ScheduledTask, ScheduledTaskPermission};
use aiden_tools::coding::{CodingToolsOptions, build_coding_tools};
use async_trait::async_trait;
use serde_json::Value;

use crate::scheduled_ext::QuickJsScheduledCodemodeSandbox;

fn workspace_folder_for(stores: &PortableConfigStores, workspace_id: &str) -> Option<PathBuf> {
    let local = stores.local.load().ok()?;
    let rec = local
        .get("workspaces")?
        .as_array()?
        .iter()
        .find(|w| w.get("id").and_then(AidenValue::as_str) == Some(workspace_id))?;
    if rec.get("permission").and_then(AidenValue::as_str) == Some("none") {
        return None;
    }
    let folder = rec.get("folderPath").and_then(AidenValue::as_str).filter(|s| !s.is_empty())?;
    let path = PathBuf::from(folder);
    path.is_dir().then_some(path)
}

struct DesktopCodemodeToolExecutor {
    tools: HashMap<String, Arc<dyn AgentTool>>,
}

#[async_trait]
impl ScheduledCodemodeToolExecutor for DesktopCodemodeToolExecutor {
    async fn execute(&self, name: &str, args: Value) -> Result<ScheduledCodemodeToolOutcome, String> {
        let Some(tool) = self.tools.get(name).cloned() else {
            return Err(format!("Tool {name} is not permitted."));
        };
        let args_str = serde_json::to_string(&args).map_err(|e| e.to_string())?;
        let parsed = aiden_json::parse(&args_str).unwrap_or(AidenValue::Object(AidenObject::new()));
        let obj = parsed.as_object().cloned().unwrap_or_default();
        let res = tool.execute("codemode", obj, CancelSignal::new(), ToolUpdates::new()).await.map_err(|e| e.0)?;
        let text = res.first_text().unwrap_or("").to_owned();
        if res.is_error == Some(true) {
            return Err(if text.is_empty() { format!("Tool {name} failed.") } else { text });
        }
        let value = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
        Ok(ScheduledCodemodeToolOutcome { value })
    }
}

/// Build real workspace coding tools + approved MCP tools for a desktop scheduled task,
/// excluding forbidden scheduled codemode tools (`schedule_task`, `ask_user_question`, etc.).
pub(crate) async fn build_desktop_codemode_tools(
    stores: &Arc<PortableConfigStores>,
    mcp: &Arc<McpManager>,
    workspace_id: Option<&str>,
    permission: ScheduledTaskPermission,
    mcp_server_ids: &[String],
) -> (Vec<ScheduledCodemodeToolDef>, Arc<dyn ScheduledCodemodeToolExecutor>) {
    let mut map: HashMap<String, Arc<dyn AgentTool>> = HashMap::new();
    let mut defs: Vec<ScheduledCodemodeToolDef> = Vec::new();

    if let Some(ws_id) = workspace_id.filter(|s| !s.is_empty())
        && let Some(folder) = workspace_folder_for(stores, ws_id)
    {
        let read_only = permission != ScheduledTaskPermission::Full;
        let opts = CodingToolsOptions::new(Vec::new(), Arc::new(SystemClock::new()));
        for spec in build_coding_tools(folder, opts) {
            if read_only && !matches!(spec.name.as_str(), "read_file" | "list_dir" | "glob" | "grep") {
                continue;
            }
            if is_forbidden_scheduled_tool(&spec.name) {
                continue;
            }
            defs.push(ScheduledCodemodeToolDef { name: spec.name.clone(), description: spec.description.clone() });
            map.insert(spec.name.clone(), Arc::new(SpecTool(spec)) as Arc<dyn AgentTool>);
        }
    }

    if !mcp_server_ids.is_empty() {
        let mcp_c = Arc::clone(mcp);
        let ids_c = mcp_server_ids.to_vec();
        if let Ok(built) =
            tokio::task::spawn_blocking(move || mcp_c.turn_tools_admitting(Some(&ids_c), None, false, false)).await
        {
            for tool in built.tools {
                let name = tool.name().to_owned();
                if is_forbidden_scheduled_tool(&name) || map.contains_key(&name) {
                    continue;
                }
                defs.push(ScheduledCodemodeToolDef { name: name.clone(), description: tool.description().to_owned() });
                map.insert(name, tool);
            }
        }
    }

    (defs, Arc::new(DesktopCodemodeToolExecutor { tools: map }))
}

struct DesktopPrecheckRunner {
    store: Arc<ScheduleStore>,
    stores: Arc<PortableConfigStores>,
    mcp: Arc<McpManager>,
}

#[async_trait]
impl PrecheckRunnerPort for DesktopPrecheckRunner {
    async fn run_precheck(
        &self,
        task: &ScheduledTask,
        state: Value,
        runs: u64,
        now_ms: i64,
    ) -> ScheduledCodemodeOutcome {
        let Some(pre) = task.precheck.as_ref() else {
            return ScheduledCodemodeOutcome::Ok {
                woke: true,
                wake_prompt: None,
                wake_summary: None,
                state: None,
                has_state: false,
                done: false,
                logs: Vec::new(),
                tool_calls: Vec::new(),
                duration_ms: 0,
            };
        };
        let mcp_ids = task.mcp_server_ids.as_deref().unwrap_or(&[]);
        let (tools, executor) =
            build_desktop_codemode_tools(&self.stores, &self.mcp, task.workspace_id.as_deref(), task.permission, mcp_ids)
                .await;
        run_scheduled_codemode_check(ScheduledCodemodeRunOptions {
            code: pre.code.clone(),
            binding: task.precheck_binding.clone(),
            skip_binding_check: false,
            args: pre.args.clone(),
            state: if state.is_null() { None } else { Some(state) },
            now_ms,
            runs,
            event: None,
            tools,
            executor,
            sandbox: Arc::new(QuickJsScheduledCodemodeSandbox),
            timeout_ms: None,
            memory_limit_bytes: None,
            max_tool_calls: None,
        })
        .await
    }

    async fn complete_task(&self, task_id: &str, now_ms: i64) {
        complete_desktop_codemode_task(&self.store, task_id, now_ms).await;
    }
}

/// Wire the desktop QuickJS cron precheck runner + persisted state store onto `execution` (`B1`).
pub fn install_precheck_runner(
    execution: &aiden_schedule::ScheduledTaskExecution,
    store: &Arc<ScheduleStore>,
    stores: &Arc<PortableConfigStores>,
    mcp: &Arc<McpManager>,
    user_data: &Path,
) {
    let runner = Arc::new(DesktopPrecheckRunner {
        store: Arc::clone(store),
        stores: Arc::clone(stores),
        mcp: Arc::clone(mcp),
    });
    let state_store = Arc::new(PrecheckStateStore::at_user_data(user_data.to_path_buf()));
    execution.set_precheck_runner(runner, state_store);
}

/// Execute one desktop JS codemode watch tick in QuickJS with real task tools (`B2`).
pub async fn run_desktop_codemode_watch(
    stores: &Arc<PortableConfigStores>,
    mcp: &Arc<McpManager>,
    task: &ScheduledTask,
    state: Option<Value>,
    runs: u64,
    now_ms: i64,
) -> ScheduledCodemodeOutcome {
    let Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { code, args }, .. }) =
        task.trigger.as_ref()
    else {
        return ScheduledCodemodeOutcome::Err {
            error: "Task does not have a codemode watch trigger.".to_owned(),
            unavailable: false,
            logs: Vec::new(),
            tool_calls: Vec::new(),
            duration_ms: 0,
        };
    };
    let mcp_ids = task.mcp_server_ids.as_deref().unwrap_or(&[]);
    let (tools, executor) =
        build_desktop_codemode_tools(stores, mcp, task.workspace_id.as_deref(), task.permission, mcp_ids).await;
    run_scheduled_codemode_check(ScheduledCodemodeRunOptions {
        code: code.clone(),
        binding: task.codemode_binding.clone(),
        skip_binding_check: false,
        args: args.clone(),
        state,
        now_ms,
        runs,
        event: None,
        tools,
        executor,
        sandbox: Arc::new(QuickJsScheduledCodemodeSandbox),
        timeout_ms: None,
        memory_limit_bytes: None,
        max_tool_calls: None,
    })
    .await
}

/// Mark a task completed and disabled when a codemode watch/precheck/push filter returns `{ done: true }`.
pub async fn complete_desktop_codemode_task(store: &Arc<ScheduleStore>, task_id: &str, now_ms: i64) {
    let patch = RuntimePatch {
        enabled: Some(false),
        next_run_at: Some(None),
        completed_at: Some(Some(now_ms)),
        ..Default::default()
    };
    drop(store.update_runtime(task_id, patch).await);
}

/// Dry-run test of a codemode check or precheck in desktop with real task tools (`M9`).
pub async fn test_desktop_codemode(
    stores: &Arc<PortableConfigStores>,
    mcp: &Arc<McpManager>,
    store: &Arc<ScheduleStore>,
    input: AppTestCodemodeInput,
) -> Result<ScheduledTaskCodemodeTestResult, String> {
    let task = match input.task_id.as_deref() {
        Some(id) => store.get(id).await,
        None => None,
    };
    let workspace_id =
        input.workspace_id.as_deref().or_else(|| task.as_ref().and_then(|t| t.workspace_id.as_deref()));
    let permission = task.as_ref().map_or(ScheduledTaskPermission::ReadOnly, |t| t.permission);
    let mcp_ids: Vec<String> = input
        .mcp_server_ids
        .clone()
        .or_else(|| task.as_ref().and_then(|t| t.mcp_server_ids.clone()))
        .unwrap_or_default();
    let (tools, executor) = build_desktop_codemode_tools(stores, mcp, workspace_id, permission, &mcp_ids).await;
    let now_ms = SystemClock::new().now_ms();
    Ok(test_scheduled_codemode_check(ScheduledCodemodeRunOptions {
        code: input.code,
        binding: None,
        skip_binding_check: true,
        args: input.args,
        state: input.state,
        now_ms,
        runs: 0,
        event: input.event,
        tools,
        executor,
        sandbox: Arc::new(QuickJsScheduledCodemodeSandbox),
        timeout_ms: None,
        memory_limit_bytes: None,
        max_tool_calls: None,
    })
    .await)
}

/// Standard `schedule_task` tool JSON schema including `run_at`, `expires_at`, `precheck`,
/// codemode watches (`every_seconds`), and `mcp_event` triggers (`M12`).
pub fn standard_schedule_tool_parameters() -> AidenValue {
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
            "cron": text("Five- or six-part cron expression. Required for create unless trigger or run_at is set."),
            "run_at": { "description": "One-shot run time (ISO-8601 timestamp, epoch ms, or relative duration like \"in 20 minutes\"). Cannot be combined with trigger." },
            "expires_at": { "description": "Optional expiry deadline (ISO-8601 timestamp, epoch ms, or relative duration). Required for sub-minute codemode watches." },
            "trigger": {
                "type": "object",
                "description": "Create only, instead of cron or run_at: watch ({kind:\"watch\", source:{type:\"url\"|\"script\"|\"codemode\", ...}, everyMinutes, everySeconds?}), mcp_event ({kind:\"mcp_event\", serverId, event, resourceUri?, args?, code?}), or webhook ({kind:\"webhook\", gapMinutes, ...})."
            },
            "precheck": {
                "type": "object",
                "description": "Optional zero-token QuickJS pre-check for cron LLM tasks: {code, args?}. Runs before invoking the model; only wakes the LLM when returning {wake:{prompt, summary?}}."
            },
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
