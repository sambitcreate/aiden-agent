//! Headless CLI helpers for `aiden schedule validate <json-file>`, `aiden schedule test <id>`,
//! unified wall-clock + codemode watch driver (`M4` + `B2`), cron precheck runner (`B1`),
//! and real task tools (`M9`) (`packages/cli/src/schedules.ts`, PR #1084 + #1154).

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use aiden_agent_core::{AgentTool, CancelSignal, SpecTool, ToolUpdates};
use aiden_agent_runtime::scheduled_codemode::{
    QuickJsCodemodeRequest, QuickJsCodemodeTool, QuickJsToolDispatcher, run_quickjs_codemode_script,
};
use aiden_chat_orchestration::mcp::McpManager;
use aiden_core::{Clock, EnvSnapshot, SystemClock};
use aiden_json::{Object as AidenObject, Value as AidenValue};
use aiden_schedule::codemode::{
    CodemodeAstScanResult, ScheduledCodemodeOutcome, ScheduledCodemodeRunOptions, ScheduledCodemodeSandboxOutput,
    ScheduledCodemodeSandboxPort, ScheduledCodemodeSandboxRequest, ScheduledCodemodeToolDef,
    ScheduledCodemodeToolExecutor, ScheduledCodemodeToolOutcome, create_scheduled_codemode_binding,
    is_forbidden_scheduled_tool, run_scheduled_codemode_check, scan_scheduled_codemode_ast,
    test_scheduled_codemode_check,
};
use aiden_schedule::codemode_triggers::{
    TransactionalTriggerState, TriggerWakeAdmission, codemode_watch_interval_ms, format_codemode_wake_payload,
    wake_delivered,
};
use aiden_schedule::cron::next_scheduled_runs;
use aiden_schedule::notification_gate::{local_day_key, local_utc_offset_minutes};
use aiden_schedule::precheck::{
    PrecheckGateOutcome, PrecheckRunnerPort, PrecheckStateRecord, PrecheckStateStore, evaluate_cron_precheck,
};
use aiden_schedule::service::{ScheduleServiceCore, ScheduledRunTrigger};
use aiden_schedule::store::{RuntimePatch, ScheduleStore};
use aiden_schedule::trigger::{
    SCHEDULED_TASK_MAX_HORIZON_MS, ScheduledTaskTrigger, ScheduledTaskWatchSource, parse_scheduled_task_precheck,
    parse_scheduled_task_trigger,
};
use aiden_schedule::types::{
    ScheduledRun, ScheduledRunResult, ScheduledTask, ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission,
};
use aiden_schedule::tz::system_timezone;
use serde_json::{Map, Value, json};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

pub const DESKTOP_ONLY_TRIGGER_ERROR: &str =
    "Tasks that run when something changes, from a link or from a connected app run in the desktop app only.";

const WATCH_FAILURES_TO_PAUSE: u32 = 3;

fn is_codemode_watch_trigger(trigger: &ScheduledTaskTrigger) -> bool {
    matches!(trigger, ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { .. }, .. })
}

/// Parameters for [`drive_cli_wall_clock`].
pub struct CliWallClockContext {
    pub service: Arc<ScheduleServiceCore>,
    pub store: Arc<ScheduleStore>,
    pub agent_dir: PathBuf,
    pub env: EnvSnapshot,
    pub rearm: Arc<Notify>,
    pub cancel: CancellationToken,
}

#[derive(Default)]
struct CliWatchTracker {
    next_due_ms: i64,
    failures: u32,
    tx_state: TransactionalTriggerState,
}

/// Unified wall-clock scheduler AND codemode watch ticker for `aiden serve` (`M4` + `B2`).
pub async fn drive_cli_wall_clock(ctx: CliWallClockContext) {
    let state_store = Arc::new(PrecheckStateStore::at_user_data(ctx.agent_dir.clone()));
    let mut watches: HashMap<String, CliWatchTracker> = HashMap::new();
    loop {
        let now = SystemClock::new().now_ms();
        let _ = ctx.service.process_due(false).await;
        let _ = ctx.service.pump_catch_up(now);

        let next_watch_delay = tick_cli_codemode_watches(&ctx, &state_store, &mut watches).await;
        let now_after = SystemClock::new().now_ms();
        let wall_delay = ctx
            .service
            .next_wall_clock_delay_ms(now_after)
            .map(Duration::from_millis)
            .unwrap_or(Duration::from_secs(60));
        let delay = match next_watch_delay {
            Some(wd) => wall_delay.min(wd),
            None => wall_delay,
        };
        tokio::select! {
            () = ctx.cancel.cancelled() => break,
            () = tokio::time::sleep(delay) => {}
            () = ctx.rearm.notified() => {}
        }
    }
}

async fn tick_cli_codemode_watches(
    ctx: &CliWallClockContext,
    state_store: &PrecheckStateStore,
    watches: &mut HashMap<String, CliWatchTracker>,
) -> Option<Duration> {
    if !ctx.service.is_globally_enabled().await || !ctx.service.is_active().await {
        return None;
    }
    let tasks = ctx.store.list().await;
    let mut active_ids = std::collections::HashSet::new();
    let mut earliest_ms: Option<i64> = None;

    for task in tasks {
        if !task.enabled || task.bot_id.is_some() {
            continue;
        }
        let Some(trigger @ ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { code, args }, .. }) =
            task.trigger.as_ref()
        else {
            continue;
        };
        let now = SystemClock::new().now_ms();
        if let Some(exp) = task.expires_at
            && now >= exp
        {
            let _ = ctx.service.process_due(false).await;
            continue;
        }
        active_ids.insert(task.id.clone());
        let interval_ms = i64::try_from(codemode_watch_interval_ms(trigger).unwrap_or(60_000)).unwrap_or(60_000);
        let entry = watches.entry(task.id.clone()).or_insert_with(|| CliWatchTracker {
            next_due_ms: now,
            failures: 0,
            tx_state: TransactionalTriggerState::default(),
        });
        if entry.next_due_ms > now {
            earliest_ms = Some(earliest_ms.map_or(entry.next_due_ms, |prev| prev.min(entry.next_due_ms)));
            continue;
        }
        entry.next_due_ms = now.saturating_add(interval_ms);
        earliest_ms = Some(earliest_ms.map_or(entry.next_due_ms, |prev| prev.min(entry.next_due_ms)));

        let saved = state_store.load(&task.id);
        let (tools, executor) = build_cli_codemode_tools(&ctx.agent_dir, &task, &ctx.env, None).await;
        let outcome = run_scheduled_codemode_check(ScheduledCodemodeRunOptions {
            code: code.clone(),
            binding: task.codemode_binding.clone(),
            skip_binding_check: false,
            args: args.clone(),
            state: if saved.state.is_null() { None } else { Some(saved.state.clone()) },
            now_ms: now,
            runs: saved.runs,
            event: None,
            tools,
            executor,
            sandbox: Arc::new(CliQuickJsSandbox),
            timeout_ms: None,
            memory_limit_bytes: None,
            max_tool_calls: None,
        })
        .await;

        match outcome {
            ScheduledCodemodeOutcome::Err { error, unavailable, .. } => {
                if unavailable {
                    continue;
                }
                entry.failures = entry.failures.saturating_add(1);
                if entry.failures >= WATCH_FAILURES_TO_PAUSE {
                    let msg: String = format!("Paused after 3 failed checks: {error}").chars().take(4_096).collect();
                    let patch = RuntimePatch {
                        enabled: Some(false),
                        last_error: Some(Some(msg)),
                        ..Default::default()
                    };
                    drop(ctx.store.update_runtime(&task.id, patch).await);
                }
            }
            ScheduledCodemodeOutcome::Ok { woke, ref state, has_state, done, .. } => {
                entry.failures = 0;
                let next_record = PrecheckStateRecord {
                    state: if has_state { state.clone().unwrap_or(Value::Null) } else { saved.state },
                    runs: saved.runs.saturating_add(1),
                };
                if !woke {
                    drop(state_store.save(&task.id, &next_record));
                    if done {
                        complete_cli_task(&ctx.store, &task.id, now).await;
                    }
                    continue;
                }
                let payload = format_codemode_wake_payload(&outcome)
                    .unwrap_or_else(|| "Codemode check requested a wake.".to_owned());
                let event_id = format!("cm-{}-{now}", task.id);
                let today = local_day_key(now, local_utc_offset_minutes(now));
                if entry.tx_state.check_admission(&event_id, now, &today) != TriggerWakeAdmission::Admitted {
                    continue;
                }
                let run_id = format!("cm-run-{now}");
                let res = ctx
                    .service
                    .run_event(
                        &task.id,
                        ScheduledRunTrigger::Event { event_id: event_id.clone(), source: "codemode".to_owned(), payload },
                        &run_id,
                    )
                    .await;
                if let Ok(run) = res
                    && wake_delivered(Some(&run))
                {
                    entry.tx_state.commit_delivered_wake(&event_id, now, &today, state.clone(), has_state, None);
                    drop(state_store.save(&task.id, &next_record));
                    if done {
                        complete_cli_task(&ctx.store, &task.id, now).await;
                    }
                }
            }
        }
    }

    watches.retain(|id, _| active_ids.contains(id));
    earliest_ms.map(|due| {
        let now = SystemClock::new().now_ms();
        Duration::from_millis(u64::try_from(due.saturating_sub(now).max(0)).unwrap_or(0))
    })
}

async fn complete_cli_task(store: &ScheduleStore, task_id: &str, now_ms: i64) {
    let patch = RuntimePatch {
        enabled: Some(false),
        next_run_at: Some(None),
        completed_at: Some(Some(now_ms)),
        ..Default::default()
    };
    drop(store.update_runtime(task_id, patch).await);
}

/// Validate a JSON task file for `aiden schedule validate <json-file>` (`validateCliTaskFile`).
pub fn validate_cli_task_file(file_path: &str) -> Value {
    validate_cli_task_file_at(file_path, SystemClock::new().now_ms())
}

/// Deterministic variant of [`validate_cli_task_file`] taking `now_ms`.
pub fn validate_cli_task_file_at(file_path: &str, now_ms: i64) -> Value {
    let text = match std::fs::read_to_string(file_path) {
        Ok(text) => text,
        Err(err) => return json!({ "valid": false, "error": err.to_string() }),
    };
    let raw: Value = match serde_json::from_str(&text) {
        Ok(val) => val,
        Err(err) => return json!({ "valid": false, "error": err.to_string() }),
    };
    validate_cli_task_value(&raw, now_ms)
}

/// Validate a parsed JSON `ScheduledTaskInput` value (`validateCliTaskFile` core).
pub fn validate_cli_task_value(raw: &Value, now_ms: i64) -> Value {
    let Some(input) = raw.as_object() else {
        return json!({ "valid": false, "error": "Task file must contain a JSON object." });
    };
    let has_trigger = input.get("trigger").is_some_and(|v| !v.is_null());
    let has_precheck = input.get("precheck").is_some_and(|v| !v.is_null());
    let has_run_at = input.get("runAt").is_some_and(|v| !v.is_null());
    let has_expires_at = input.get("expiresAt").is_some_and(|v| !v.is_null());
    let enabled = input.get("enabled").and_then(Value::as_bool) != Some(false);

    if let Some(mode) = input.get("mode")
        && !matches!(mode.as_str(), Some("llm" | "script"))
    {
        return json!({ "valid": false, "error": "Task mode must be \"llm\" or \"script\"." });
    }
    let mut parsed_run_at: Option<i64> = None;
    if has_run_at {
        let Some(run_at) = input.get("runAt").and_then(Value::as_i64) else {
            return json!({ "valid": false, "error": "runAt must be a finite epoch-millisecond integer." });
        };
        if has_trigger {
            return json!({ "valid": false, "error": "runAt cannot be combined with a trigger." });
        }
        if enabled && run_at <= now_ms {
            return json!({ "valid": false, "error": "runAt must be in the future." });
        }
        if run_at > now_ms.saturating_add(SCHEDULED_TASK_MAX_HORIZON_MS) {
            return json!({ "valid": false, "error": "runAt cannot be more than one year ahead." });
        }
        parsed_run_at = Some(run_at);
    }
    if has_expires_at {
        let Some(expires_at) = input.get("expiresAt").and_then(Value::as_i64) else {
            return json!({ "valid": false, "error": "expiresAt must be a finite epoch-millisecond integer." });
        };
        if enabled && expires_at <= now_ms {
            return json!({ "valid": false, "error": "expiresAt must be in the future." });
        }
        if expires_at > now_ms.saturating_add(SCHEDULED_TASK_MAX_HORIZON_MS) {
            return json!({ "valid": false, "error": "expiresAt cannot be more than one year ahead." });
        }
        if let Some(run_at) = parsed_run_at
            && expires_at < run_at
        {
            return json!({ "valid": false, "error": "expiresAt must be at or after runAt." });
        }
    }

    let mut approved_tools: Option<Vec<String>> = None;
    let mut digest: Option<String> = None;

    if has_trigger {
        let trigger = match parse_scheduled_task_trigger(input.get("trigger").unwrap_or(&Value::Null)) {
            Ok(t) => t,
            Err(err) => return json!({ "valid": false, "error": err }),
        };
        if !is_codemode_watch_trigger(&trigger) {
            return json!({ "valid": false, "error": DESKTOP_ONLY_TRIGGER_ERROR });
        }
        if input.get("mode").and_then(Value::as_str).is_some_and(|m| m != "llm") {
            return json!({ "valid": false, "error": "Codemode watches require Ask Aiden (llm) mode." });
        }
        if let ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Codemode { code, .. },
            every_seconds,
            ..
        } = &trigger
        {
            if every_seconds.is_some_and(|s| s < 60) && !has_expires_at {
                return json!({
                    "valid": false,
                    "error": "Sub-minute codemode watches require an expiration time (expiresAt)."
                });
            }
            match scan_scheduled_codemode_ast(code) {
                CodemodeAstScanResult::Ok { tools, digest: d } => {
                    approved_tools = Some(tools);
                    digest = Some(d);
                }
                CodemodeAstScanResult::Err { error, .. } => {
                    return json!({ "valid": false, "error": error });
                }
            }
        }
    }

    if has_precheck {
        if has_trigger {
            return json!({ "valid": false, "error": "Pre-checks cannot be combined with a trigger." });
        }
        if input.get("mode").and_then(Value::as_str).is_some_and(|m| m != "llm") {
            return json!({ "valid": false, "error": "Pre-checks require Ask Aiden (llm) mode." });
        }
        let precheck = match parse_scheduled_task_precheck(input.get("precheck").unwrap_or(&Value::Null)) {
            Ok(p) => p,
            Err(err) => return json!({ "valid": false, "error": err }),
        };
        match scan_scheduled_codemode_ast(&precheck.code) {
            CodemodeAstScanResult::Ok { tools, digest: d } => {
                approved_tools = Some(tools);
                digest = Some(d);
            }
            CodemodeAstScanResult::Err { error, .. } => {
                return json!({ "valid": false, "error": error });
            }
        }
    }

    if !has_trigger && !has_run_at {
        let Some(cron) = input.get("cron").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
            return json!({ "valid": false, "error": "Provide a cron expression, runAt timestamp, or trigger." });
        };
        let tz = input
            .get("timezone")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(system_timezone);
        if let Err(err) = next_scheduled_runs(cron, &tz, 1, now_ms) {
            return json!({ "valid": false, "error": err });
        }
    }

    let mut out = Map::new();
    out.insert("valid".to_owned(), Value::Bool(true));
    if let Some(tools) = approved_tools {
        out.insert("approvedTools".to_owned(), json!(tools));
    }
    if let Some(d) = digest {
        out.insert("digest".to_owned(), Value::String(d));
    }
    Value::Object(out)
}

/// Prepare a `ScheduledTaskInput` for CLI `save`: rejects desktop-only triggers (allowing zero-token
/// codemode watches), and pins `codemode_binding` / `precheck_binding` from scanned AST.
pub fn prepare_cli_save_input(input: &mut ScheduledTaskInput) -> Result<(), String> {
    let now_ms = SystemClock::new().now_ms();
    if let Some(Some(trigger)) = &input.trigger {
        if !is_codemode_watch_trigger(trigger) {
            return Err(DESKTOP_ONLY_TRIGGER_ERROR.to_owned());
        }
        if input.mode != Some(ScheduledTaskMode::Llm) {
            return Err("Codemode watches require Ask Aiden (llm) mode.".to_owned());
        }
        if let ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { code, .. }, .. } = trigger {
            input.codemode_binding = Some(create_scheduled_codemode_binding(code, now_ms)?);
        }
    }
    if let Some(Some(precheck)) = &input.precheck {
        input.precheck_binding = Some(create_scheduled_codemode_binding(&precheck.code, now_ms)?);
    }
    Ok(())
}

struct CliQuickJsSandbox;
struct CliExecutorBridge(Arc<dyn ScheduledCodemodeToolExecutor>);

impl QuickJsToolDispatcher for CliExecutorBridge {
    fn call_tool<'life0, 'life1, 'async_trait>(
        &'life0 self,
        name: &'life1 str,
        args: AidenValue,
    ) -> Pin<Box<dyn Future<Output = Result<AidenValue, String>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let serde_args: Value = serde_json::from_str(&aiden_json::to_string(&args)).unwrap_or(Value::Null);
            let outcome = self.0.execute(name, serde_args).await?;
            let text = serde_json::to_string(&outcome.value).map_err(|e| e.to_string())?;
            aiden_json::parse(&text).map_err(|e| e.to_string())
        })
    }
}

impl ScheduledCodemodeSandboxPort for CliQuickJsSandbox {
    fn execute<'life0, 'async_trait>(
        &'life0 self,
        request: ScheduledCodemodeSandboxRequest,
        executor: Arc<dyn ScheduledCodemodeToolExecutor>,
    ) -> Pin<Box<dyn Future<Output = Result<ScheduledCodemodeSandboxOutput, String>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let out = run_quickjs_codemode_script(
                QuickJsCodemodeRequest {
                    wrapped_code: request.wrapped_code,
                    tools: request
                        .tools
                        .into_iter()
                        .map(|t| QuickJsCodemodeTool { name: t.name, description: t.description })
                        .collect(),
                    input_json: request.input_json,
                    timeout_ms: request.timeout_ms,
                    memory_limit_bytes: request.memory_limit_bytes,
                    max_tool_calls: request.max_tool_calls,
                },
                Arc::new(CliExecutorBridge(executor)),
            )
            .await?;
            let value = out.value.and_then(|v| serde_json::from_str::<Value>(&aiden_json::to_string(&v)).ok());
            Ok(ScheduledCodemodeSandboxOutput {
                ok: out.ok,
                value,
                logs: out.logs,
                tool_calls: out.tool_calls,
                error: out.error,
            })
        })
    }
}

struct CliAgentToolExecutor {
    tools: HashMap<String, Arc<dyn AgentTool>>,
}

impl ScheduledCodemodeToolExecutor for CliAgentToolExecutor {
    fn execute<'life0, 'life1, 'async_trait>(
        &'life0 self,
        name: &'life1 str,
        args: Value,
    ) -> Pin<Box<dyn Future<Output = Result<ScheduledCodemodeToolOutcome, String>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        let tool = self.tools.get(name).cloned();
        let name = name.to_owned();
        Box::pin(async move {
            let Some(tool) = tool else {
                return Err(format!("Tool {name} is not permitted."));
            };
            let args_text = serde_json::to_string(&args).map_err(|e| e.to_string())?;
            let parsed = aiden_json::parse(&args_text).unwrap_or(AidenValue::Object(AidenObject::new()));
            let obj = parsed.as_object().cloned().unwrap_or_default();
            let res = tool.execute("codemode", obj, CancelSignal::new(), ToolUpdates::new()).await.map_err(|e| e.0)?;
            let text = res.first_text().unwrap_or("").to_owned();
            if res.is_error == Some(true) {
                return Err(if text.is_empty() { format!("Tool {name} failed.") } else { text });
            }
            let value = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
            Ok(ScheduledCodemodeToolOutcome { value, is_error: false })
        })
    }
}

fn find_cli_workspace_folder(agent_dir: &Path, workspace_id: &str) -> Option<PathBuf> {
    let raw = std::fs::read_to_string(agent_dir.join("workspaces.json")).ok()?;
    let list: Vec<Value> = serde_json::from_str(&raw).ok()?;
    let entry = list.into_iter().find(|w| w.get("id").and_then(Value::as_str) == Some(workspace_id))?;
    if entry.get("access").and_then(Value::as_str) != Some("full") {
        return None;
    }
    let folder = entry.get("folderPath").and_then(Value::as_str).filter(|s| !s.is_empty())?;
    let path = PathBuf::from(folder);
    path.is_dir().then_some(path)
}

/// Build real workspace coding tools + approved MCP tools for a CLI scheduled task (`M9` + `B1` + `B2`).
pub async fn build_cli_codemode_tools(
    agent_dir: &Path,
    task: &ScheduledTask,
    env: &EnvSnapshot,
    shared_mcp: Option<Arc<McpManager>>,
) -> (Vec<ScheduledCodemodeToolDef>, Arc<dyn ScheduledCodemodeToolExecutor>) {
    let mut map: HashMap<String, Arc<dyn AgentTool>> = HashMap::new();
    let mut defs: Vec<ScheduledCodemodeToolDef> = Vec::new();

    if let Some(ws_id) = task.workspace_id.as_deref().filter(|s| !s.is_empty())
        && let Some(folder) = find_cli_workspace_folder(agent_dir, ws_id)
    {
        let read_only = task.permission != ScheduledTaskPermission::Full;
        if let Ok(specs) = crate::daemon_turns::cli_workspace_coding_tools(&folder, None, read_only, env) {
            for spec in specs {
                if is_forbidden_scheduled_tool(&spec.name) {
                    continue;
                }
                defs.push(ScheduledCodemodeToolDef { name: spec.name.clone(), description: spec.description.clone() });
                map.insert(spec.name.clone(), Arc::new(SpecTool(spec)) as Arc<dyn AgentTool>);
            }
        }
    }

    let mcp_ids = task.mcp_server_ids.as_deref().unwrap_or(&[]);
    if !mcp_ids.is_empty() {
        let mgr = shared_mcp.unwrap_or_else(|| crate::daemon_turns::shared_cli_mcp_manager(agent_dir, env));
        if aiden_mcp::selection::selected_mcp_servers(&mgr.configured_servers(), Some(mcp_ids), None).is_ok() {
            let ids_c = mcp_ids.to_vec();
            let mgr_c = Arc::clone(&mgr);
            if let Ok(tools) = tokio::task::spawn_blocking(move || mgr_c.turn_tools(Some(&ids_c), None, false).tools).await {
                for tool in tools {
                    let name = tool.name().to_owned();
                    if is_forbidden_scheduled_tool(&name) || map.contains_key(&name) {
                        continue;
                    }
                    defs.push(ScheduledCodemodeToolDef { name: name.clone(), description: tool.description().to_owned() });
                    map.insert(name, tool);
                }
            }
        }
    }

    (defs, Arc::new(CliAgentToolExecutor { tools: map }))
}

struct CliPrecheckRunner {
    agent_dir: PathBuf,
    store: Arc<ScheduleStore>,
    env: EnvSnapshot,
    shared_mcp: Option<Arc<McpManager>>,
}

#[async_trait::async_trait]
impl PrecheckRunnerPort for CliPrecheckRunner {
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
        let (tools, executor) = build_cli_codemode_tools(&self.agent_dir, task, &self.env, self.shared_mcp.clone()).await;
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
            sandbox: Arc::new(CliQuickJsSandbox),
            timeout_ms: None,
            memory_limit_bytes: None,
            max_tool_calls: None,
        })
        .await
    }

    async fn complete_task(&self, task_id: &str, now_ms: i64) {
        complete_cli_task(&self.store, task_id, now_ms).await;
    }
}

/// Deferred precheck state commit applied strictly after CLI scheduled inference succeeds.
pub struct CliPendingPrecheckCommit {
    state_store: Arc<PrecheckStateStore>,
    store: Arc<ScheduleStore>,
    task_id: String,
    next_record: PrecheckStateRecord,
    done: bool,
}

impl CliPendingPrecheckCommit {
    pub async fn commit(self, now_ms: i64) {
        drop(self.state_store.save(&self.task_id, &self.next_record));
        if self.done {
            complete_cli_task(&self.store, &self.task_id, now_ms).await;
        }
    }
}

/// Outcome of evaluating a CLI task's cron precheck before calling the model (`B1`).
pub enum CliPrecheckStep {
    Proceed,
    Recorded(ScheduledRun),
    Wake { event_text: String, commit: CliPendingPrecheckCommit },
}

/// Parameters for [`run_cli_cron_precheck`].
pub struct CliPrecheckRequest<'a> {
    pub agent_dir: &'a Path,
    pub store: &'a Arc<ScheduleStore>,
    pub task: &'a ScheduledTask,
    pub by_hand: bool,
    pub run_id: &'a str,
    pub started_at: i64,
    pub env: &'a EnvSnapshot,
    pub shared_mcp: Option<Arc<McpManager>>,
}

/// Evaluate `task.precheck` inside `aiden serve` before calling the LLM (`B1`).
pub async fn run_cli_cron_precheck(req: CliPrecheckRequest<'_>) -> Result<CliPrecheckStep, String> {
    if req.task.precheck.is_none() || req.task.trigger.is_some() {
        return Ok(CliPrecheckStep::Proceed);
    }
    let state_store = Arc::new(PrecheckStateStore::at_user_data(req.agent_dir.to_path_buf()));
    let runner = CliPrecheckRunner {
        agent_dir: req.agent_dir.to_path_buf(),
        store: Arc::clone(req.store),
        env: req.env.clone(),
        shared_mcp: req.shared_mcp,
    };
    match evaluate_cron_precheck(req.task, &runner, state_store.as_ref(), req.started_at).await {
        PrecheckGateOutcome::Proceed => Ok(CliPrecheckStep::Proceed),
        PrecheckGateOutcome::SkipSilent { output, .. } => {
            let recorded = req
                .store
                .record_run(ScheduledRun {
                    id: req.run_id.to_owned(),
                    task_id: req.task.id.clone(),
                    started_at: req.started_at,
                    finished_at: SystemClock::new().now_ms(),
                    result: ScheduledRunResult::Silent,
                    output,
                    error: None,
                    chat_id: None,
                    cancelled: None,
                    skip_reason: Some("precheck_silent".to_owned()),
                    by_hand: req.by_hand.then_some(true),
                })
                .await?;
            Ok(CliPrecheckStep::Recorded(recorded))
        }
        PrecheckGateOutcome::Error { error, unavailable } => {
            let bounded: String = error.chars().take(4_096).collect();
            let recorded = req
                .store
                .record_run(ScheduledRun {
                    id: req.run_id.to_owned(),
                    task_id: req.task.id.clone(),
                    started_at: req.started_at,
                    finished_at: SystemClock::new().now_ms(),
                    result: if unavailable { ScheduledRunResult::Skipped } else { ScheduledRunResult::Error },
                    output: if unavailable { bounded.clone() } else { String::new() },
                    error: Some(bounded),
                    chat_id: None,
                    cancelled: None,
                    skip_reason: None,
                    by_hand: req.by_hand.then_some(true),
                })
                .await?;
            Ok(CliPrecheckStep::Recorded(recorded))
        }
        PrecheckGateOutcome::Wake { event_text, next_record, done } => Ok(CliPrecheckStep::Wake {
            event_text,
            commit: CliPendingPrecheckCommit {
                state_store,
                store: Arc::clone(req.store),
                task_id: req.task.id.clone(),
                next_record,
                done,
            },
        }),
    }
}

fn extract_task_codemode_source(task: &ScheduledTask) -> Option<(String, Option<Value>)> {
    match (&task.trigger, &task.precheck) {
        (Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { code, args }, .. }), _) => {
            Some((code.clone(), args.clone()))
        }
        (Some(ScheduledTaskTrigger::McpEvent { code: Some(code), args, .. }), _) => {
            Some((code.clone(), args.clone().map(Value::Object)))
        }
        (_, Some(pre)) => Some((pre.code.clone(), pre.args.clone())),
        _ => None,
    }
}

/// Execute `aiden schedule test <id>` with real workspace/MCP task tools (`M9`).
pub async fn test_cli_task_codemode(store: &ScheduleStore, agent_dir: &Path, task_id: &str) -> Result<Value, String> {
    let Some(task) = store.get(task_id).await else {
        return Err(format!("Scheduled task {task_id} not found."));
    };
    let Some((code, args)) = extract_task_codemode_source(&task) else {
        return Err("This scheduled task does not have a codemode check or pre-check.".to_owned());
    };
    let state_store = PrecheckStateStore::at_user_data(agent_dir.to_path_buf());
    let saved = state_store.load(&task.id);
    let env = EnvSnapshot::capture_all();
    let (tools, executor) = build_cli_codemode_tools(agent_dir, &task, &env, None).await;
    let result = test_scheduled_codemode_check(ScheduledCodemodeRunOptions {
        code,
        binding: None,
        skip_binding_check: true,
        args,
        state: if saved.state.is_null() { None } else { Some(saved.state) },
        now_ms: SystemClock::new().now_ms(),
        runs: saved.runs,
        event: None,
        tools,
        executor,
        sandbox: Arc::new(CliQuickJsSandbox),
        timeout_ms: None,
        memory_limit_bytes: None,
        max_tool_calls: None,
    })
    .await;
    serde_json::to_value(result).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_780_000_000_000;

    #[test]
    fn validate_cli_task_value_accepts_valid_cron_run_at_codemode_and_precheck_and_rejects_bad_inputs() {
        let cron_ok = validate_cli_task_value(&json!({ "name": "Daily", "cron": "0 9 * * *", "timezone": "UTC" }), NOW);
        assert_eq!(cron_ok["valid"], json!(true));

        let run_at_ok = validate_cli_task_value(&json!({ "name": "Once", "runAt": NOW + 60_000 }), NOW);
        assert_eq!(run_at_ok["valid"], json!(true));

        let run_at_past = validate_cli_task_value(&json!({ "name": "Past", "runAt": NOW - 1 }), NOW);
        assert_eq!(run_at_past["valid"], json!(false));

        let webhook_err = validate_cli_task_value(
            &json!({ "name": "Hook", "mode": "llm", "trigger": { "kind": "webhook", "gapMinutes": 5 } }),
            NOW,
        );
        assert_eq!(webhook_err["valid"], json!(false));
        assert_eq!(webhook_err["error"], json!(DESKTOP_ONLY_TRIGGER_ERROR));

        let fast_no_exp = validate_cli_task_value(
            &json!({
                "name": "Fast",
                "mode": "llm",
                "trigger": {
                    "kind": "watch",
                    "source": { "type": "codemode", "code": "return null;" },
                    "everyMinutes": 1,
                    "everySeconds": 30
                }
            }),
            NOW,
        );
        assert_eq!(fast_no_exp["valid"], json!(false));

        let fast_ok = validate_cli_task_value(
            &json!({
                "name": "Fast",
                "mode": "llm",
                "expiresAt": NOW + 3_600_000,
                "trigger": {
                    "kind": "watch",
                    "source": { "type": "codemode", "code": "const x = await tools.github.list({}); return null;" },
                    "everyMinutes": 1,
                    "everySeconds": 30
                }
            }),
            NOW,
        );
        assert_eq!(fast_ok["valid"], json!(true));
        assert_eq!(fast_ok["approvedTools"], json!(["github.list"]));
        assert_eq!(fast_ok["digest"].as_str().map(str::len), Some(64));

        // M10: invalid JS syntax fails validation.
        let bad_js = validate_cli_task_value(
            &json!({
                "name": "Bad JS",
                "mode": "llm",
                "cron": "0 * * * *",
                "timezone": "UTC",
                "precheck": { "code": "const x = ;" }
            }),
            NOW,
        );
        assert_eq!(bad_js["valid"], json!(false));

        let pre_ok = validate_cli_task_value(
            &json!({
                "name": "Precheck",
                "mode": "llm",
                "cron": "0 * * * *",
                "timezone": "UTC",
                "precheck": { "code": "return null;" }
            }),
            NOW,
        );
        assert_eq!(pre_ok["valid"], json!(true));
        assert!(pre_ok["digest"].is_string());
    }

    #[tokio::test]
    async fn test_cli_task_codemode_runs_real_quickjs_dry_run_with_real_workspace_tools() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ws_dir = dir.path().join("project");
        std::fs::create_dir_all(&ws_dir).expect("mkdir");
        std::fs::write(ws_dir.join("signal.txt"), "STATUS=ALERT\n").expect("write");
        std::fs::write(
            dir.path().join("workspaces.json"),
            serde_json::to_string(&json!([{
                "id": "ws-1",
                "name": "Project",
                "folderPath": ws_dir.to_string_lossy(),
                "access": "full"
            }]))
            .expect("json"),
        )
        .expect("write workspaces");

        let store = ScheduleStore::in_memory(Some(Arc::new(|| NOW)));
        let task = store
            .save(&ScheduledTaskInput {
                name: "Dry run with real tools".to_owned(),
                mode: Some(ScheduledTaskMode::Llm),
                cron: String::new(),
                timezone: Some("UTC".to_owned()),
                workspace_id: Some("ws-1".to_owned()),
                prompt: Some("Alert me.".to_owned()),
                permission: Some(ScheduledTaskPermission::ReadOnly),
                trigger: Some(Some(ScheduledTaskTrigger::Watch {
                    source: ScheduledTaskWatchSource::Codemode {
                        code: "const text = await tools.read_file({ path: 'signal.txt' }); return { state: { seen: true }, wake: { prompt: 'File says: ' + String(text).trim() } };".to_owned(),
                        args: None,
                    },
                    every_minutes: 15,
                    every_seconds: None,
                    agent_proposed: None,
                })),
                ..ScheduledTaskInput::default()
            })
            .await
            .expect("saved");

        let out = test_cli_task_codemode(&store, dir.path(), &task.id).await.expect("test succeeds");
        assert_eq!(out["ok"], json!(true), "{out}");
        assert_eq!(out["wouldWake"], json!(true));
        assert!(out["wakePrompt"].as_str().unwrap_or("").contains("STATUS=ALERT"), "{out}");
        assert_eq!(out["nextState"], json!({ "seen": true }));
    }

    #[tokio::test]
    async fn cli_scheduler_precheck_silent_records_silent_run_and_never_calls_model() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ws_dir = dir.path().join("project");
        std::fs::create_dir_all(&ws_dir).expect("mkdir");
        std::fs::write(
            dir.path().join("workspaces.json"),
            serde_json::to_string(&json!([{
                "id": "ws-pre",
                "name": "Project",
                "folderPath": ws_dir.to_string_lossy(),
                "access": "full"
            }]))
            .expect("json"),
        )
        .expect("write workspaces");

        let scheduler = crate::serve_startup::CliScheduler::open(dir.path().to_path_buf());
        // Deliberately omit provider/model — if precheck didn't short-circuit, LLM execution would
        // error with "Select an explicit provider and model...".
        let mut input = ScheduledTaskInput {
            name: "Silent precheck".to_owned(),
            mode: Some(ScheduledTaskMode::Llm),
            cron: "0 * * * *".to_owned(),
            timezone: Some("UTC".to_owned()),
            workspace_id: Some("ws-pre".to_owned()),
            prompt: Some("Never send this to model.".to_owned()),
            permission: Some(ScheduledTaskPermission::ReadOnly),
            precheck: Some(Some(aiden_schedule::trigger::ScheduledTaskCodemodePrecheck {
                code: "return { state: { checks: (state?.checks || 0) + 1 } };".to_owned(),
                args: None,
            })),
            ..ScheduledTaskInput::default()
        };
        prepare_cli_save_input(&mut input).expect("prepare");
        let task = scheduler.store.save(&input).await.expect("save");
        scheduler.start().await.expect("start");

        let run = scheduler.run_now(&task.id, Some("pre-silent-1")).await.expect("run_now");
        assert_eq!(run.result, ScheduledRunResult::Silent, "{run:?}");
        assert_eq!(run.skip_reason.as_deref(), Some("precheck_silent"));
        let saved_state = PrecheckStateStore::at_user_data(dir.path().to_path_buf()).load(&task.id);
        assert_eq!(saved_state.runs, 1);
        assert_eq!(saved_state.state, json!({ "checks": 1 }));
        scheduler.stop_and_settle().await;
    }

    #[tokio::test]
    async fn cli_scheduler_wall_clock_expires_overdue_task_and_runs_codemode_watch_to_done() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ws_dir = dir.path().join("project");
        std::fs::create_dir_all(&ws_dir).expect("mkdir");
        std::fs::write(
            dir.path().join("workspaces.json"),
            serde_json::to_string(&json!([{
                "id": "ws-watch",
                "name": "Project",
                "folderPath": ws_dir.to_string_lossy(),
                "access": "full"
            }]))
            .expect("json"),
        )
        .expect("write workspaces");

        let scheduler = crate::serve_startup::CliScheduler::open(dir.path().to_path_buf());
        let now = SystemClock::new().now_ms();

        // 1. M4: save a task expiring in 150ms — CliScheduler wall-clock must expire and disable it.
        let expiring = scheduler
            .store
            .save(&ScheduledTaskInput {
                name: "Expiring on serve".to_owned(),
                mode: Some(ScheduledTaskMode::Llm),
                cron: "0 9 * * *".to_owned(),
                timezone: Some("UTC".to_owned()),
                workspace_id: Some("ws-watch".to_owned()),
                prompt: Some("Daily.".to_owned()),
                expires_at: Some(Some(now + 150)),
                ..ScheduledTaskInput::default()
            })
            .await
            .expect("save expiring");

        // 2. B2: save a codemode watch that runs in QuickJS, updates state, and returns `{ done: true }`.
        let mut watch_input = ScheduledTaskInput {
            name: "Self-completing JS watch".to_owned(),
            mode: Some(ScheduledTaskMode::Llm),
            cron: String::new(),
            timezone: Some("UTC".to_owned()),
            workspace_id: Some("ws-watch".to_owned()),
            prompt: Some("Never called.".to_owned()),
            permission: Some(ScheduledTaskPermission::ReadOnly),
            expires_at: Some(Some(now + 3_600_000)),
            trigger: Some(Some(ScheduledTaskTrigger::Watch {
                source: ScheduledTaskWatchSource::Codemode {
                    code: "return { state: { ticked: true }, done: true };".to_owned(),
                    args: None,
                },
                every_minutes: 1,
                every_seconds: Some(15),
                agent_proposed: None,
            })),
            ..ScheduledTaskInput::default()
        };
        prepare_cli_save_input(&mut watch_input).expect("prepare watch");
        let watch = scheduler.store.save(&watch_input).await.expect("save watch");

        scheduler.start().await.expect("start");
        let mut expired_ok = false;
        let mut watch_done = false;
        for _ in 0..40 {
            if let Some(t) = scheduler.store.get(&expiring.id).await
                && !t.enabled
                && t.last_result == Some(ScheduledRunResult::Skipped)
            {
                expired_ok = true;
            }
            if let Some(w) = scheduler.store.get(&watch.id).await
                && !w.enabled
                && w.completed_at.is_some()
            {
                watch_done = true;
            }
            if expired_ok && watch_done {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(expired_ok, "M4: CliScheduler wall-clock must expire overdue task");
        assert!(watch_done, "B2: CliScheduler must execute codemode watch and complete on done:true");
        let watch_state = PrecheckStateStore::at_user_data(dir.path().to_path_buf()).load(&watch.id);
        assert_eq!(watch_state.state, json!({ "ticked": true }));
        scheduler.stop_and_settle().await;
    }
}
