//! Scheduled task & run history store (`schedules.json` and `schedule-runs.json`).
//!
//! Ports `main/services/schedule-store-core.ts`.

use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::sync::Arc;

use aiden_core::{Clock, SystemClock};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::bot_routine::{
    bot_routine_cron, bot_routine_retry_request_id, is_path_safe_bot_capability_id, parse_bot_routine_date,
    validate_bot_routine_schedule,
};
use crate::cron::{assert_chat_task_cadence, next_scheduled_run};
use crate::guard::{
    ASSISTANT_SCHEDULE_EXECUTION_PROFILE, ScheduledTaskExecutionBoundary, assert_assistant_schedule_execution_boundary,
    assert_safe_scheduled_prompt, validate_scheduled_mcp_server_ids,
};
use crate::trigger::{
    ScheduledTaskTrigger, ScheduledTaskWatchSource, TASK_CONNECTOR_NEEDS_SOURCE, validate_script_name,
};
use crate::types::{
    BotRoutineSchedule, BotRoutineTiming, BotWakeUpMarker, PendingRoutineFire, RoutineRetry, ScheduledRun,
    ScheduledRunResult, ScheduledTask, ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission,
};
use crate::tz::{system_timezone, validate_timezone, year_in_timezone};

const RUNS_PER_TASK: usize = 50;
const STORED_OUTPUT_LIMIT: usize = 64 * 1024;
const STORED_ERROR_LIMIT: usize = 4 * 1024;

/// A write-ahead hook run before a Bot routine fire claim is published (`beforePublish`).
pub type RoutineClaimHook<'a> = &'a (dyn Fn(&ScheduledTask) -> Result<(), String> + Send + Sync);

pub const SCRIPT_REVIEW_REQUIRED: &str = "Review and save this script before enabling the scheduled task.";

fn clean_optional(value: Option<&str>, limit: usize) -> Option<String> {
    let trimmed = value?.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(limit).collect())
}

fn next_task_revision(timestamp: i64, previous: Option<i64>) -> i64 {
    match previous {
        None => timestamp,
        Some(prev) => timestamp.max(prev + 1),
    }
}

fn stored_trigger(trigger: ScheduledTaskTrigger) -> ScheduledTaskTrigger {
    match trigger {
        ScheduledTaskTrigger::Connector { every_minutes, condition, source, .. } => {
            ScheduledTaskTrigger::Connector { every_minutes, condition, source, source_choice_id: None }
        }
        other => other,
    }
}

fn assert_trigger_shape(
    trigger: &ScheduledTaskTrigger,
    bot_id: Option<&str>,
    mode: ScheduledTaskMode,
    permission: ScheduledTaskPermission,
) -> Result<(), String> {
    if bot_id.is_some() {
        return Err("A Bot routine can't have a task trigger.".to_owned());
    }
    if mode != ScheduledTaskMode::Llm {
        return Err(
            "A task that runs when something changes asks Aiden. Use a script watch to check with a script.".to_owned()
        );
    }
    if matches!(trigger, ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Script { .. }, .. })
        && permission != ScheduledTaskPermission::Full
    {
        return Err("A script watch runs a script unattended, so the task needs Full permission.".to_owned());
    }
    Ok(())
}

fn assert_bot_routine_shape(task: &ScheduledTask, schedule: &BotRoutineSchedule) -> Result<(), String> {
    let bot_id = task.bot_id.as_deref().unwrap_or_default();
    if !is_path_safe_bot_capability_id(bot_id, 160) {
        return Err("Invalid routine Bot.".to_owned());
    }
    if task.mode != ScheduledTaskMode::Llm
        || task.workspace_id.is_some()
        || task.script.is_some()
        || task.mcp_server_ids.as_ref().is_some_and(|ids| !ids.is_empty())
        || task.mcp_server_bindings.as_ref().is_some_and(|bindings| !bindings.is_empty())
        || task.execution_profile.is_some()
        || task.provider_id.is_some()
        || task.model.is_some()
        || task.provider_fingerprint.is_some()
    {
        return Err("A Bot routine only carries a message for its Bot.".to_owned());
    }
    if task.cron != bot_routine_cron(schedule)? {
        return Err("The routine schedule does not match its timing.".to_owned());
    }
    Ok(())
}

fn is_wake_up_marker(marker: &BotWakeUpMarker) -> bool {
    marker.set_at >= 0
}

fn observe_queued_retries(fires: Option<Vec<PendingRoutineFire>>) -> Option<Vec<PendingRoutineFire>> {
    fires.map(|fires| {
        fires
            .into_iter()
            .map(|mut fire| {
                if fire.retry.is_some() {
                    fire.observe_only = Some(true);
                }
                fire
            })
            .collect()
    })
}

fn normalize_input(
    input: &ScheduledTaskInput,
    existing: Option<&ScheduledTask>,
    now_ms: i64,
) -> Result<ScheduledTask, String> {
    let name: String = input.name.trim().chars().take(120).collect();
    if name.is_empty() {
        return Err("Task name is required.".to_owned());
    }
    let mode = input.mode.ok_or_else(|| "Invalid task mode.".to_owned())?;
    let tz_input = input.timezone.as_deref().or_else(|| existing.map(|e| e.timezone.as_str())).unwrap_or("");
    let sys_tz = system_timezone();
    let timezone = validate_timezone(if tz_input.is_empty() { &sys_tz } else { tz_input })?;
    if let Some(input_bot) = input.bot_id.as_deref()
        && let Some(existing) = existing
        && existing.bot_id.as_deref() != Some(input_bot)
    {
        return Err("A routine cannot move to another Bot.".to_owned());
    }
    let bot_id = existing.and_then(|e| e.bot_id.clone()).or_else(|| input.bot_id.clone());
    if bot_id.is_none() && input.routine_schedule.is_some() {
        return Err("Only Bot routines use a routine schedule.".to_owned());
    }
    let routine_schedule = if bot_id.is_some() {
        let raw = input.routine_schedule.clone().or_else(|| existing.and_then(|e| e.routine_schedule.clone()));
        let Some(raw) = raw else { return Err("Invalid routine schedule.".to_owned()) };
        Some(validate_bot_routine_schedule(&raw)?)
    } else {
        None
    };

    let trigger = match &input.trigger {
        Some(None) => None,
        Some(Some(t)) => Some(stored_trigger(t.clone())),
        None => existing.and_then(|e| e.trigger.clone()),
    };
    let cron = if trigger.is_some() {
        String::new()
    } else if let Some(schedule) = &routine_schedule {
        bot_routine_cron(schedule)?
    } else {
        input.cron.trim().to_owned()
    };
    let enabled = input.enabled.or_else(|| existing.map(|e| e.enabled)).unwrap_or(true);
    let prompt = if mode == ScheduledTaskMode::Llm { clean_optional(input.prompt.as_deref(), 32 * 1024) } else { None };
    let script = if mode == ScheduledTaskMode::Script {
        Some(validate_script_name(input.script.as_deref().unwrap_or(""))?)
    } else {
        None
    };
    if mode == ScheduledTaskMode::Llm && prompt.is_none() {
        return Err("LLM tasks require a prompt.".to_owned());
    }
    if let Some(p) = &prompt {
        assert_safe_scheduled_prompt(p)?;
    }
    if mode == ScheduledTaskMode::Script && input.permission != Some(ScheduledTaskPermission::Full) {
        return Err("Script tasks require Full permission because scripts can change the system.".to_owned());
    }
    if let Some(profile) = &input.execution_profile
        && profile != ASSISTANT_SCHEDULE_EXECUTION_PROFILE
    {
        return Err("Invalid scheduled task execution profile.".to_owned());
    }

    let workspace_id = clean_optional(input.workspace_id.as_deref(), 512);
    let permission =
        input.permission.or_else(|| existing.map(|e| e.permission)).unwrap_or(ScheduledTaskPermission::ReadOnly);
    let mcp_server_ids = match &input.mcp_server_ids {
        None => existing.and_then(|e| e.mcp_server_ids.clone()),
        Some(ids) => validate_scheduled_mcp_server_ids(Some(ids))?,
    };
    let mcp_server_bindings = match &input.mcp_server_bindings {
        None => existing.and_then(|e| e.mcp_server_bindings.clone()),
        Some(b) => Some(b.clone()),
    };
    let has_mcp = mcp_server_ids.as_ref().is_some_and(|ids| !ids.is_empty());
    if has_mcp && mode != ScheduledTaskMode::Llm {
        return Err("Only Ask Aiden tasks can use MCP servers.".to_owned());
    }
    if has_mcp && permission != ScheduledTaskPermission::Full {
        return Err("MCP-enabled scheduled tasks require Full permission.".to_owned());
    }

    let execution_profile =
        input.execution_profile.clone().or_else(|| existing.and_then(|e| e.execution_profile.clone()));
    let web_search_enabled = if mode == ScheduledTaskMode::Llm && execution_profile.is_none() {
        input.web_search_enabled.or_else(|| existing.map(|e| e.web_search_enabled)).unwrap_or(false)
    } else {
        false
    };
    let main_owned_assistant_update = input.execution_profile.as_deref() == Some(ASSISTANT_SCHEDULE_EXECUTION_PROFILE);
    let existing_is_assistant =
        existing.and_then(|e| e.execution_profile.as_deref()) == Some(ASSISTANT_SCHEDULE_EXECUTION_PROFILE);
    let provider_id = if existing_is_assistant && !main_owned_assistant_update {
        existing.and_then(|e| e.provider_id.clone())
    } else {
        clean_optional(input.provider_id.as_deref(), 512)
    };
    let model = if existing_is_assistant && !main_owned_assistant_update {
        existing.and_then(|e| e.model.clone())
    } else {
        clean_optional(input.model.as_deref(), 512)
    };
    let provider_fingerprint = if existing_is_assistant && !main_owned_assistant_update {
        existing.and_then(|e| e.provider_fingerprint.clone())
    } else {
        clean_optional(input.provider_fingerprint.as_deref(), 64)
    };

    assert_assistant_schedule_execution_boundary(&ScheduledTaskExecutionBoundary {
        execution_profile: execution_profile.as_deref(),
        mode,
        permission,
        script: script.as_deref(),
        workspace_id: workspace_id.as_deref(),
        mcp_server_ids: mcp_server_ids.as_deref(),
        mcp_server_bindings: mcp_server_bindings.as_deref(),
        provider_id: provider_id.as_deref(),
        model: model.as_deref(),
        provider_fingerprint: provider_fingerprint.as_deref(),
        web_search_enabled,
    })?;

    let perm_for_trigger = if mode == ScheduledTaskMode::Script { ScheduledTaskPermission::Full } else { permission };
    if let Some(t) = &trigger {
        assert_trigger_shape(t, bot_id.as_deref(), mode, perm_for_trigger)?;
    }

    let trigger_script = match &trigger {
        Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Script { script: s }, .. }) => {
            Some(validate_script_name(s)?)
        }
        _ => None,
    };
    let bound_script_name = script.as_deref().or(trigger_script.as_deref());
    let script_binding = if bound_script_name.is_some() { input.script_binding.clone() } else { None };
    if let Some(expected_name) = bound_script_name {
        let matches = script_binding
            .as_ref()
            .is_some_and(|b| Path::new(&b.selection).file_name().and_then(|n| n.to_str()) == Some(expected_name));
        if !matches {
            return Err(SCRIPT_REVIEW_REQUIRED.to_owned());
        }
    }

    let next_run_at =
        if enabled && trigger.is_none() { Some(next_scheduled_run(&cron, &timezone, now_ms)?) } else { None };
    if let Some(BotRoutineSchedule::Once { date, .. }) = &routine_schedule
        && let Some(next_run_at) = next_run_at
    {
        let (year, ..) = parse_bot_routine_date(date)?;
        if year_in_timezone(next_run_at, &timezone) != Some(year) {
            return Err("Pick a time in the future for this routine.".to_owned());
        }
    }

    let origin_chat_id = if bot_id.is_some() {
        None
    } else if let Some(ex) = existing {
        if workspace_id == ex.workspace_id { ex.origin_chat_id.clone() } else { None }
    } else {
        clean_optional(input.origin_chat_id.as_deref(), 200)
    };
    if origin_chat_id.is_some() && trigger.is_none() {
        assert_chat_task_cadence(&cron, &timezone, now_ms)?;
    }

    let chat_id = existing.filter(|ex| workspace_id == ex.workspace_id).and_then(|ex| ex.chat_id.clone());
    let retired_retries = existing
        .is_some_and(|ex| !enabled || !ex.enabled || ex.prompt != prompt || ex.cron != cron || ex.timezone != timezone);
    let pending_routine_fires = if bot_id.is_some() {
        if retired_retries {
            observe_queued_retries(existing.and_then(|ex| ex.pending_routine_fires.clone()))
        } else {
            existing.and_then(|ex| ex.pending_routine_fires.clone())
        }
    } else {
        None
    };
    let enabled_at = if bot_id.is_some() {
        if existing.is_some_and(|ex| !ex.enabled) && enabled {
            Some(now_ms)
        } else {
            existing.and_then(|ex| ex.enabled_at)
        }
    } else {
        None
    };
    let source_proposal_id = if bot_id.is_some() {
        existing.and_then(|ex| ex.source_proposal_id.clone()).or_else(|| input.source_proposal_id.clone())
    } else {
        None
    };
    let wake_up = if bot_id.is_some() {
        let marker = match existing {
            Some(ex) => ex.wake_up.clone(),
            None => input.wake_up.clone(),
        };
        marker.filter(is_wake_up_marker)
    } else {
        None
    };
    let last_error = existing.and_then(|ex| {
        if (ex.last_error.as_deref() == Some(TASK_CONNECTOR_NEEDS_SOURCE)
            && !matches!(trigger, Some(ScheduledTaskTrigger::Connector { .. })))
            || (bound_script_name.is_some() && script_binding.is_some())
        {
            None
        } else {
            ex.last_error.clone()
        }
    });

    Ok(ScheduledTask {
        id: existing
            .map(|e| e.id.clone())
            .or_else(|| clean_optional(input.id.as_deref(), 160))
            .unwrap_or_else(|| Uuid::new_v4().to_string()),
        name,
        enabled,
        mode,
        cron,
        timezone,
        next_run_at,
        last_run_at: existing.and_then(|e| e.last_run_at),
        workspace_id,
        provider_id,
        model,
        provider_fingerprint,
        prompt,
        script,
        script_binding,
        permission,
        mcp_server_ids,
        mcp_server_bindings,
        execution_profile,
        web_search_enabled,
        chat_id,
        origin_chat_id,
        trigger,
        bot_id: bot_id.clone(),
        routine_schedule: routine_schedule.clone(),
        pending_routine_fires,
        enabled_at,
        source_proposal_id,
        wake_up,
        notify: input.notify.or_else(|| existing.map(|e| e.notify)).unwrap_or(true),
        last_result: existing.and_then(|e| e.last_result),
        last_error,
        // Turning a chat task back on starts a new count of failed runs.
        failure_paused_at: if bot_id.is_some() {
            None
        } else if existing.is_some_and(|e| !e.enabled) && enabled {
            Some(now_ms)
        } else {
            existing.and_then(|e| e.failure_paused_at)
        },
        created_at: existing.map_or(now_ms, |e| e.created_at),
        updated_at: next_task_revision(now_ms, existing.map(|e| e.updated_at)),
    })
    .and_then(|task| {
        if let Some(schedule) = &routine_schedule {
            assert_bot_routine_shape(&task, schedule)?;
        }
        Ok(task)
    })
}

/// Scheduler-owned fields [`ScheduleStore::update_runtime`] may change (`None` = untouched).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimePatch {
    pub next_run_at: Option<Option<i64>>,
    pub enabled: Option<bool>,
    pub last_result: Option<ScheduledRunResult>,
    pub last_error: Option<Option<String>>,
    /// TS `lastRunAt`.
    pub last_run_at: Option<Option<i64>>,
    /// TS `chatId` (a chat claim).
    pub chat_id: Option<Option<String>>,
    /// TS `failurePausedAt`.
    pub failure_paused_at: Option<Option<i64>>,
}

/// Runs right before a task-file write is published, with the whole draft (TS persistence
/// `beforeCommit`): an error refuses the write and leaves the stored tasks unchanged.
pub type TasksBeforeCommit = Arc<dyn Fn(&[ScheduledTask]) -> Result<(), String> + Send + Sync>;

/// Runs right after a task-file write is published, with the committed tasks (TS persistence
/// `afterCommit`): a write that lands and then reports failure leaves the stored tasks changed.
pub type TasksAfterCommit = Arc<dyn Fn(&[ScheduledTask]) -> Result<(), String> + Send + Sync>;

/// TS persistence and store seams the scheduler races against: `MemoryPersistence.beforeCommit` on
/// the task and run files, and the async `store.get` / `store.list` / `store.updateRuntime` the
/// scheduler awaits. Every hook runs with no store lock held, so a held hook lets another write
/// land first; the held write then re-reads the newer state (or is refused by its `is_current`
/// owner check at publication). Production installs none.
#[async_trait::async_trait]
pub trait ScheduleStoreGate: Send + Sync {
    /// `store.get(id)` resolved `task`; a hook may hold it or fail the read.
    async fn after_get(&self, _id: &str, task: Option<ScheduledTask>) -> Result<Option<ScheduledTask>, String> {
        Ok(task)
    }
    /// Before `store.list()` reads.
    async fn before_list(&self) -> Result<(), String> {
        Ok(())
    }
    /// Before `store.updateRuntime(id, ..)` starts its write.
    async fn before_update_runtime(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }
    /// The task-file draft about to be published (TS task persistence `beforeCommit`).
    async fn before_tasks_commit(&self, _draft: &[ScheduledTask]) -> Result<(), String> {
        Ok(())
    }
    /// A task-file write was published.
    async fn after_tasks_commit(&self, _tasks: &[ScheduledTask]) {}
    /// The run-file draft about to be published (TS run persistence `beforeCommit`).
    async fn before_runs_commit(&self, _draft: &[ScheduledRun]) -> Result<(), String> {
        Ok(())
    }
}

/// What a task-file mutation decided: publish the draft, or leave the file as it is.
enum Mutation<R> {
    Commit(R),
    Skip(R),
}

/// TS DataStore: a write whose owner stopped being current is refused at publication.
pub const RUNTIME_OWNER_INACTIVE: &str = "The renderer document is no longer active.";

/// A committed save and the task it replaced (`None` for a new task), for
/// [`ScheduleStore::restore_if_revision`] (TS `saveWithRollback`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedWithRollback {
    pub task: ScheduledTask,
    pub previous: Option<ScheduledTask>,
}

/// TS `scheduledTaskScriptName`: the script a task runs (a script task) or checks with (a script
/// watch), if any.
pub fn scheduled_task_script_name(task: &ScheduledTask) -> Option<&str> {
    if task.mode == ScheduledTaskMode::Script {
        return task.script.as_deref();
    }
    match &task.trigger {
        Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Script { script }, .. }) => {
            Some(script.as_str())
        }
        _ => None,
    }
}

/// TS `assertAssistantScheduleExecutionBoundary(existing)` + `assertScriptBindingPresent(existing)`:
/// a task is turned on only inside its approved boundary and with its reviewed script.
fn assert_can_enable(task: &ScheduledTask) -> Result<(), String> {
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
    })?;
    if scheduled_task_script_name(task).is_some() && task.script_binding.is_none() {
        return Err(SCRIPT_REVIEW_REQUIRED.to_owned());
    }
    Ok(())
}

/// TS `resolveProviderId` (`configStore.resolveProviderId`): the safe identity a stored task's
/// provider must use — a protected custom alias, or the legacy Pi id migration.
pub type ProviderIdResolver = Arc<dyn Fn(Option<&str>) -> Result<Option<String>, String> + Send + Sync>;

/// TS `migrateLegacyPiProviderId`: the default resolver when the profile has no alias registry.
pub fn migrate_legacy_pi_provider_id(provider_id: Option<&str>) -> Option<String> {
    match provider_id {
        Some("azure-openai-responses") => Some("azure".to_owned()),
        Some("gemini") | Some("google-gemini") => Some("google".to_owned()),
        Some("moonshot") => Some("moonshotai".to_owned()),
        other => other.map(str::to_owned),
    }
}

/// In-memory or file-backed persistence for scheduled tasks and runs.
#[derive(Clone)]
pub struct ScheduleStore {
    inner: Arc<Mutex<StoreData>>,
    tasks_path: Option<std::path::PathBuf>,
    runs_path: Option<std::path::PathBuf>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    before_commit: Arc<std::sync::Mutex<Option<TasksBeforeCommit>>>,
    after_commit: Arc<std::sync::Mutex<Option<TasksAfterCommit>>>,
    provider_id_resolver: Arc<std::sync::Mutex<ProviderIdResolver>>,
    gate: Arc<std::sync::Mutex<Option<Arc<dyn ScheduleStoreGate>>>>,
}

struct StoreData {
    tasks: Vec<ScheduledTask>,
    runs: Vec<ScheduledRun>,
    /// Bumped by every published write, so a write that waited on a gate re-reads newer state.
    version: u64,
    /// Stored entries no task could be read from. TS writes mutate the raw stored array, so an
    /// unreadable entry survives every write; they are written back after the tasks.
    unreadable: Vec<serde_json::Value>,
}

fn always_current() -> bool {
    true
}

impl ScheduleStore {
    fn with_data(
        tasks: Vec<ScheduledTask>,
        runs: Vec<ScheduledRun>,
        tasks_path: Option<std::path::PathBuf>,
        runs_path: Option<std::path::PathBuf>,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(StoreData { tasks, runs, version: 0, unreadable: Vec::new() })),
            tasks_path,
            runs_path,
            now,
            before_commit: Arc::default(),
            after_commit: Arc::default(),
            provider_id_resolver: Arc::new(std::sync::Mutex::new(Arc::new(|id: Option<&str>| {
                Ok(migrate_legacy_pi_provider_id(id))
            }))),
            gate: Arc::default(),
        }
    }

    /// Create an in-memory store (for tests).
    pub fn in_memory(now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>) -> Self {
        let now = now.unwrap_or_else(|| {
            let clock = SystemClock::new();
            Arc::new(move || clock.now_ms())
        });
        Self::with_data(Vec::new(), Vec::new(), None, None, now)
    }

    /// Open a disk-backed store under `profile_dir` (`schedules.json` & `schedule-runs.json`).
    pub fn open(profile_dir: &Path) -> Self {
        let tasks_path = profile_dir.join("schedules.json");
        let runs_path = profile_dir.join("schedule-runs.json");
        let clock = SystemClock::new();
        // NOTE(R-sched-D1): stored tasks go through the same quarantine as TS reads.
        let tasks = std::fs::read_to_string(&tasks_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<serde_json::Value>>(&s).ok())
            .map(|raw| load_stored_tasks(&raw, clock.now_ms()))
            .unwrap_or_default();
        let (tasks, unreadable) = tasks;
        let runs = std::fs::read_to_string(&runs_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<ScheduledRun>>(&s).ok())
            .unwrap_or_default();
        let store = Self::with_data(tasks, runs, Some(tasks_path), Some(runs_path), Arc::new(move || clock.now_ms()));
        if let Ok(mut guard) = store.inner.try_lock() {
            guard.unreadable = unreadable;
        }
        store
    }

    /// [`ScheduleStore::open`] reading time from `now` (the desktop's launch clock), so task
    /// revisions and `nextRunAt` follow the same clock the scheduler fires on.
    pub fn open_with_now(profile_dir: &Path, now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        let mut store = Self::open(profile_dir);
        store.now = now;
        store
    }

    /// The store's current time (epoch ms).
    pub fn now_ms(&self) -> i64 {
        (self.now)()
    }

    /// Install (or clear) the hook that sees every task-file draft before it is published.
    pub fn set_before_commit(&self, hook: Option<TasksBeforeCommit>) {
        *self.before_commit.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = hook;
    }

    /// Install (or clear) the hook that runs after a task-file write is published.
    pub fn set_after_commit(&self, hook: Option<TasksAfterCommit>) {
        *self.after_commit.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = hook;
    }

    /// Wire TS `resolveProviderId`: a stored task's provider identity is migrated on read and on
    /// save, so a later provider claiming a historic id can never inherit a schedule.
    pub fn set_provider_id_resolver(&self, resolver: ProviderIdResolver) {
        *self.provider_id_resolver.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = resolver;
    }

    fn resolve_provider_id(&self, provider_id: Option<&str>) -> Result<Option<String>, String> {
        let resolver = {
            let guard = self.provider_id_resolver.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            Arc::clone(&guard)
        };
        resolver(provider_id)
    }

    /// Install (or clear) the store gate (see [`ScheduleStoreGate`]).
    pub fn set_gate(&self, gate: Option<Arc<dyn ScheduleStoreGate>>) {
        *self.gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = gate;
    }

    fn current_gate(&self) -> Option<Arc<dyn ScheduleStoreGate>> {
        self.gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// Publish `draft` as the task list: the owner must still be current before and after the
    /// commit hook, and the disk write happens before memory changes, so a refused or failed
    /// write leaves both untouched.
    fn commit_tasks(
        &self,
        data: &mut StoreData,
        draft: Vec<ScheduledTask>,
        is_current: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), String> {
        if !is_current() {
            return Err(RUNTIME_OWNER_INACTIVE.to_owned());
        }
        let hook = self.before_commit.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        if let Some(hook) = hook {
            hook(&draft)?;
        }
        if !is_current() {
            return Err(RUNTIME_OWNER_INACTIVE.to_owned());
        }
        Self::persist_tasks(&self.tasks_path, &draft, &data.unreadable)?;
        data.tasks = draft;
        data.version += 1;
        let after = self.after_commit.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        if let Some(after) = after {
            after(&data.tasks)?;
        }
        Ok(())
    }

    /// TS `tasks.update(mutation, isCurrent)`: apply `mutation` to a copy of the stored tasks and
    /// publish it while `is_current` holds. With a gate installed the commit waits on it without
    /// the store lock; a write that landed meanwhile makes this one re-apply `mutation` to the
    /// newer tasks, so it never overwrites them with a stale copy.
    async fn update_tasks<R>(
        &self,
        mut mutation: impl FnMut(&mut Vec<ScheduledTask>, i64) -> Result<Mutation<R>, String>,
        is_current: &(dyn Fn() -> bool + Sync),
    ) -> Result<R, String> {
        loop {
            let gate = self.current_gate();
            let mut guard = self.inner.lock().await;
            let version = guard.version;
            let mut draft = guard.tasks.clone();
            let result = match mutation(&mut draft, (self.now)())? {
                Mutation::Skip(result) => return Ok(result),
                Mutation::Commit(result) => result,
            };
            let Some(gate) = gate else {
                self.commit_tasks(&mut guard, draft, is_current)?;
                return Ok(result);
            };
            if !is_current() {
                return Err(RUNTIME_OWNER_INACTIVE.to_owned());
            }
            drop(guard);
            gate.before_tasks_commit(&draft).await?;
            let mut guard = self.inner.lock().await;
            if guard.version != version {
                continue;
            }
            self.commit_tasks(&mut guard, draft, is_current)?;
            let committed = guard.tasks.clone();
            drop(guard);
            gate.after_tasks_commit(&committed).await;
            return Ok(result);
        }
    }

    /// TS `runs.update(mutation, isCurrent)` (see [`ScheduleStore::update_tasks`]).
    async fn update_runs(
        &self,
        mutation: impl Fn(&mut Vec<ScheduledRun>),
        is_current: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), String> {
        loop {
            let gate = self.current_gate();
            let mut guard = self.inner.lock().await;
            let version = guard.version;
            let mut draft = guard.runs.clone();
            mutation(&mut draft);
            if !is_current() {
                return Err(RUNTIME_OWNER_INACTIVE.to_owned());
            }
            if let Some(gate) = gate {
                drop(guard);
                gate.before_runs_commit(&draft).await?;
                guard = self.inner.lock().await;
                if guard.version != version {
                    continue;
                }
                if !is_current() {
                    return Err(RUNTIME_OWNER_INACTIVE.to_owned());
                }
            }
            Self::persist_runs(&self.runs_path, &draft)?;
            guard.runs = draft;
            guard.version += 1;
            return Ok(());
        }
    }

    /// TS `store.updateRuntime(id, patch)`: scheduler-owned fields only (`nextRunAt`, `enabled`,
    /// `lastRunAt`, `lastResult`, `lastError`, `chatId`, `failurePausedAt`). Returns the updated task.
    pub async fn update_runtime(&self, id: &str, patch: RuntimePatch) -> Result<ScheduledTask, String> {
        self.update_runtime_if(id, patch, &always_current).await
    }

    /// [`ScheduleStore::update_runtime`] that publishes only while `is_current` holds (TS
    /// `updateRuntime(id, patch, isCurrent)`), rechecked right before the write is published.
    pub async fn update_runtime_if(
        &self,
        id: &str,
        patch: RuntimePatch,
        is_current: &(dyn Fn() -> bool + Sync),
    ) -> Result<ScheduledTask, String> {
        if let Some(gate) = self.current_gate() {
            gate.before_update_runtime(id).await?;
        }
        self.update_tasks(
            |draft, now_ms| {
                let Some(task) = draft.iter_mut().find(|t| t.id == id) else {
                    return Err(format!("Scheduled task {id} not found."));
                };
                if patch.enabled == Some(true) {
                    assert_can_enable(task)?;
                }
                if let Some(next) = patch.next_run_at {
                    task.next_run_at = next;
                }
                if let Some(enabled) = patch.enabled {
                    task.enabled = enabled;
                }
                if let Some(result) = patch.last_result {
                    task.last_result = Some(result);
                }
                if let Some(error) = patch.last_error.clone() {
                    task.last_error = error.map(|e| e.chars().take(STORED_ERROR_LIMIT).collect());
                }
                if let Some(at) = patch.last_run_at {
                    task.last_run_at = at;
                }
                if let Some(chat_id) = patch.chat_id.clone() {
                    task.chat_id = chat_id;
                }
                if let Some(at) = patch.failure_paused_at {
                    task.failure_paused_at = at;
                }
                task.updated_at = next_task_revision(now_ms, Some(task.updated_at));
                Ok(Mutation::Commit(task.clone()))
            },
            is_current,
        )
        .await
    }

    fn persist_tasks(
        path: &Option<std::path::PathBuf>,
        tasks: &[ScheduledTask],
        unreadable: &[serde_json::Value],
    ) -> Result<(), String> {
        let Some(p) = path else {
            return Ok(());
        };
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut stored = Vec::with_capacity(tasks.len() + unreadable.len());
        for task in tasks {
            stored.push(serde_json::to_value(task).map_err(|e| e.to_string())?);
        }
        stored.extend(unreadable.iter().cloned());
        let json = serde_json::to_string_pretty(&stored).map_err(|e| e.to_string())?;
        aiden_fs::write_file_atomic(p, json.as_bytes(), aiden_fs::WriteAtomic::default()).map_err(|e| e.to_string())
    }

    fn persist_runs(path: &Option<std::path::PathBuf>, runs: &[ScheduledRun]) -> Result<(), String> {
        let Some(p) = path else {
            return Ok(());
        };
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(runs).map_err(|e| e.to_string())?;
        aiden_fs::write_file_atomic(p, json.as_bytes(), aiden_fs::WriteAtomic::default()).map_err(|e| e.to_string())
    }

    /// TS `list()`: normalize, migrate each task's provider identity (persisting the safe alias on
    /// first read, as a real revision), then return newest first.
    pub async fn list(&self) -> Vec<ScheduledTask> {
        let tasks = self.inner.lock().await.tasks.clone();
        let mut migrated: Vec<(String, Option<String>, Option<String>)> = Vec::new();
        let mut resolved = Vec::with_capacity(tasks.len());
        for task in &tasks {
            match self.resolve_provider_id(task.provider_id.as_deref()) {
                Ok(provider_id) if provider_id != task.provider_id => {
                    migrated.push((task.id.clone(), task.provider_id.clone(), provider_id.clone()));
                    let mut next = task.clone();
                    next.provider_id = provider_id;
                    resolved.push(next);
                }
                _ => resolved.push(task.clone()),
            }
        }
        if migrated.is_empty() {
            resolved.sort_by_key(|task| std::cmp::Reverse(task.created_at));
            return resolved;
        }
        // Persist the alias on first read. A concurrent edit that already chose another provider
        // is never overwritten: only a task still holding the historic id is migrated.
        let persisted = self
            .update_tasks(
                |draft, now_ms| {
                    let mut changed = false;
                    for (id, from, to) in &migrated {
                        let Some(task) = draft.iter_mut().find(|t| &t.id == id) else { continue };
                        if &task.provider_id != from {
                            continue;
                        }
                        task.provider_id = to.clone();
                        task.updated_at = next_task_revision(now_ms, Some(task.updated_at));
                        changed = true;
                    }
                    Ok(if changed { Mutation::Commit(()) } else { Mutation::Skip(()) })
                },
                &always_current,
            )
            .await;
        if persisted.is_err() {
            // The migrated identities still answer this read (TS resolves before it persists).
            resolved.sort_by_key(|task| std::cmp::Reverse(task.created_at));
            return resolved;
        }
        // Re-read so the caller sees the persisted identities (TS recurses into `list`).
        let mut out = self.inner.lock().await.tasks.clone();
        out.sort_by_key(|task| std::cmp::Reverse(task.created_at));
        out
    }

    /// TS `get(id)` = `(await list()).find(..)`: a read migrates the stored provider identity.
    pub async fn get(&self, id: &str) -> Option<ScheduledTask> {
        self.list().await.into_iter().find(|t| t.id == id)
    }

    /// The scheduler's `await store.get(id)`: [`ScheduleStore::get`] through the gate, which may
    /// hold the read or fail it.
    pub async fn get_checked(&self, id: &str) -> Result<Option<ScheduledTask>, String> {
        let task = self.get(id).await;
        match self.current_gate() {
            Some(gate) => gate.after_get(id, task).await,
            None => Ok(task),
        }
    }

    /// The scheduler's `await store.list()`: [`ScheduleStore::list`] through the gate.
    pub async fn list_checked(&self) -> Result<Vec<ScheduledTask>, String> {
        if let Some(gate) = self.current_gate() {
            gate.before_list().await?;
        }
        Ok(self.list().await)
    }

    pub async fn save(&self, input: &ScheduledTaskInput) -> Result<ScheduledTask, String> {
        Ok(self.save_with_rollback(input, None, &always_current).await?.task)
    }

    /// TS `saveWithRollback(input, isCurrent, expectedUpdatedAt)`: commits the save (refused when
    /// the stored revision is not `expected_updated_at`, or the owner stopped being current) and
    /// returns the task it replaced, so a cancelled save can be undone with
    /// [`ScheduleStore::restore_if_revision`].
    pub async fn save_with_rollback(
        &self,
        input: &ScheduledTaskInput,
        expected_updated_at: Option<i64>,
        is_current: &(dyn Fn() -> bool + Sync),
    ) -> Result<SavedWithRollback, String> {
        if !is_current() {
            return Err("Scheduled task save was cancelled.".to_owned());
        }
        // TS `resolveProviderId(input.providerId)` before the write: the stored task keeps the
        // protected alias, never the id the renderer sent.
        let resolved_input = {
            let resolved = self.resolve_provider_id(input.provider_id.as_deref())?;
            let mut next = input.clone();
            next.provider_id = resolved;
            next
        };
        let input = &resolved_input;
        let (task, previous) = self
            .update_tasks(
                |draft, now_ms| {
                    let existing_idx = input.id.as_deref().and_then(|id| draft.iter().position(|t| t.id == id));
                    let previous = existing_idx.map(|i| draft[i].clone());
                    if let Some(expected) = expected_updated_at
                        && previous.as_ref().map(|t| t.updated_at) != Some(expected)
                    {
                        return Err(
                            "This automation changed before the edit was saved. List it again and retry.".to_owned()
                        );
                    }
                    let task = normalize_input(input, previous.as_ref(), now_ms)?;
                    if let Some(idx) = existing_idx {
                        draft[idx] = task.clone();
                    } else {
                        draft.push(task.clone());
                    }
                    Ok(Mutation::Commit((task, previous)))
                },
                &|| true,
            )
            .await?;
        if !is_current() {
            drop(self.restore_if_revision(&task.id, task.updated_at, previous).await);
            return Err("Scheduled task save was cancelled.".to_owned());
        }
        Ok(SavedWithRollback { task, previous })
    }

    /// TS `restoreIfRevision`: put `previous` back (or drop a task that had none) only while the
    /// stored task is still at `expected_updated_at`, so a newer write is never rolled back.
    pub async fn restore_if_revision(
        &self,
        id: &str,
        expected_updated_at: i64,
        previous: Option<ScheduledTask>,
    ) -> Result<bool, String> {
        self.update_tasks(
            |draft, _| {
                let Some(index) = draft.iter().position(|t| t.id == id) else {
                    return Ok(Mutation::Skip(false));
                };
                if draft[index].updated_at != expected_updated_at {
                    return Ok(Mutation::Skip(false));
                }
                match previous.clone() {
                    Some(previous) => draft[index] = previous,
                    None => {
                        draft.remove(index);
                    }
                }
                Ok(Mutation::Commit(true))
            },
            &always_current,
        )
        .await
    }

    pub async fn remove(&self, id: &str) -> Result<bool, String> {
        let removed = self
            .update_tasks(
                |draft, _| {
                    let Some(index) = draft.iter().position(|t| t.id == id) else {
                        return Ok(Mutation::Skip(false));
                    };
                    draft.remove(index);
                    Ok(Mutation::Commit(true))
                },
                &always_current,
            )
            .await?;
        if removed {
            self.update_runs(|runs| runs.retain(|r| r.task_id != id), &always_current).await?;
        }
        Ok(removed)
    }

    /// TS `changeEnabled`: returns the changed task and the task before the change.
    async fn change_enabled(&self, id: &str, enabled: bool) -> Result<(ScheduledTask, ScheduledTask), String> {
        self.update_tasks(
            |draft, now_ms| {
                let Some(task) = draft.iter_mut().find(|t| t.id == id) else {
                    return Err(format!("Scheduled task {id} not found."));
                };
                let previous = task.clone();
                if enabled {
                    assert_can_enable(task)?;
                }
                task.enabled = enabled;
                task.next_run_at = if enabled && task.trigger.is_none() {
                    Some(next_scheduled_run(&task.cron, &task.timezone, now_ms)?)
                } else {
                    None
                };
                // Turning a chat task back on starts a new count of failed runs.
                if task.bot_id.is_none() && enabled && !previous.enabled {
                    task.failure_paused_at = Some(now_ms);
                }
                task.updated_at = next_task_revision(now_ms, Some(task.updated_at));
                Ok(Mutation::Commit((task.clone(), previous)))
            },
            &always_current,
        )
        .await
    }

    pub async fn set_enabled(&self, id: &str, enabled: bool) -> Result<ScheduledTask, String> {
        Ok(self.change_enabled(id, enabled).await?.0)
    }

    /// TS `pauseWithRollback`: pauses the task and returns it with the task before the pause, for
    /// [`ScheduleStore::restore_if_revision`].
    pub async fn pause_with_rollback(&self, id: &str) -> Result<(ScheduledTask, ScheduledTask), String> {
        self.change_enabled(id, false).await
    }

    /// Persist a main-minted dedicated chat id BEFORE invoking `create`, avoiding orphaned chats.
    pub async fn ensure_chat_id<Fut>(&self, task_id: &str, create: impl FnOnce(String) -> Fut) -> Result<String, String>
    where
        Fut: Future<Output = Result<String, String>>,
    {
        let minted = format!("scheduled-{}", Uuid::new_v4());
        let (claimed, fresh) = self
            .update_tasks(
                |draft, now_ms| {
                    let Some(task) = draft.iter_mut().find(|t| t.id == task_id) else {
                        return Err(format!("Scheduled task {task_id} not found."));
                    };
                    if let Some(existing) = &task.chat_id {
                        return Ok(Mutation::Skip((existing.clone(), false)));
                    }
                    task.chat_id = Some(minted.clone());
                    task.updated_at = next_task_revision(now_ms, Some(task.updated_at));
                    Ok(Mutation::Commit((minted.clone(), true)))
                },
                &always_current,
            )
            .await?;
        if !fresh {
            return Ok(claimed);
        }
        create(claimed).await
    }

    /// `claimRoutineFire`: claim and advance one Bot fire in the same durable task-file write.
    pub async fn claim_routine_fire(
        &self,
        id: &str,
        fire_time: i64,
        next_run_at: Option<i64>,
    ) -> Result<ScheduledTask, String> {
        self.claim_routine_fire_guarded(id, fire_time, next_run_at, fire_time, None).await
    }

    /// `claimRoutineFire` with an occurrence time and a write-ahead hook that can refuse the
    /// claim before publication (`Protected choice could not be saved`).
    pub async fn claim_routine_fire_guarded(
        &self,
        id: &str,
        fire_time: i64,
        next_run_at: Option<i64>,
        occurrence_time: i64,
        before_publish: Option<RoutineClaimHook<'_>>,
    ) -> Result<ScheduledTask, String> {
        self.claim_routine_fire_if(id, fire_time, next_run_at, occurrence_time, before_publish, &always_current).await
    }

    /// [`Self::claim_routine_fire_guarded`] while `is_current` holds: a pause or an edit that
    /// lands first keeps the fire unclaimed.
    pub async fn claim_routine_fire_if(
        &self,
        id: &str,
        fire_time: i64,
        next_run_at: Option<i64>,
        occurrence_time: i64,
        before_publish: Option<RoutineClaimHook<'_>>,
        is_current: &(dyn Fn() -> bool + Sync),
    ) -> Result<ScheduledTask, String> {
        self.update_tasks(
            |draft, now_ms| {
                let Some(index) = draft.iter().position(|task| task.id == id) else {
                    return Err("This routine fire is no longer due.".to_owned());
                };
                let existing = draft[index].clone();
                if existing.bot_id.is_none() || !existing.enabled || existing.next_run_at != Some(fire_time) {
                    return Err("This routine fire is no longer due.".to_owned());
                }
                if occurrence_time < fire_time || occurrence_time < 0 {
                    return Err("This routine occurrence is invalid.".to_owned());
                }
                let mut pending = existing.pending_routine_fires.clone().unwrap_or_default();
                if pending.len() >= RUNS_PER_TASK {
                    return Err("This routine has too many unsettled fires.".to_owned());
                }
                if let Some(before) = before_publish {
                    before(&existing)?;
                }
                if !is_current() {
                    return Err("This routine fire is no longer current.".to_owned());
                }
                let once = matches!(existing.routine_schedule, Some(BotRoutineSchedule::Once { .. }));
                pending.push(PendingRoutineFire {
                    fire_time: occurrence_time,
                    routine_timing: Some(BotRoutineTiming {
                        scheduled_for: Some(occurrence_time),
                        timezone: Some(existing.timezone.clone()),
                    }),
                    observe_only: None,
                    request_id: format!("routine:{id}:{occurrence_time}"),
                    prompt: existing.prompt.clone().unwrap_or_default(),
                    name: existing.name.clone(),
                    retry: None,
                });
                let claimed = ScheduledTask {
                    enabled: if once { false } else { existing.enabled },
                    next_run_at: if once { None } else { next_run_at },
                    pending_routine_fires: Some(pending),
                    updated_at: next_task_revision(now_ms, Some(existing.updated_at)),
                    ..existing
                };
                draft[index] = claimed.clone();
                Ok(Mutation::Commit(claimed))
            },
            is_current,
        )
        .await
    }

    /// `addRoutineRetry`: queue a delayed retry of a failed Bot routine fire as a pending fire
    /// due at `at`. Returns false when the routine is gone, it is already queued, or the queue is
    /// full.
    pub async fn add_routine_retry(
        &self,
        id: &str,
        failed_run_id: &str,
        attempt: u8,
        at: i64,
        verified_tool_free: Option<bool>,
        routine_timing: Option<BotRoutineTiming>,
    ) -> Result<bool, String> {
        self.update_tasks(
            |draft, now_ms| {
                let Some(index) = draft.iter().position(|task| task.id == id) else {
                    return Ok(Mutation::Skip(false));
                };
                let existing = draft[index].clone();
                if existing.bot_id.is_none() {
                    return Ok(Mutation::Skip(false));
                }
                let request_id = bot_routine_retry_request_id(failed_run_id, attempt);
                let pending = existing.pending_routine_fires.clone().unwrap_or_default();
                if pending.iter().any(|fire| fire.request_id == request_id) {
                    return Ok(Mutation::Skip(false));
                }
                if pending.len() >= RUNS_PER_TASK {
                    return Ok(Mutation::Skip(false));
                }
                let timing = routine_timing.clone().or_else(|| {
                    pending
                        .iter()
                        .find(|fire| fire.request_id == failed_run_id)
                        .and_then(|fire| fire.routine_timing.clone())
                });
                let mut next = pending;
                next.push(PendingRoutineFire {
                    fire_time: at,
                    routine_timing: timing,
                    observe_only: None,
                    request_id,
                    prompt: existing.prompt.clone().unwrap_or_default(),
                    name: existing.name.clone(),
                    retry: Some(RoutineRetry {
                        failed_run_id: failed_run_id.to_owned(),
                        attempt,
                        verified_tool_free: verified_tool_free.filter(|value| *value),
                    }),
                });
                let updated = ScheduledTask {
                    pending_routine_fires: Some(next),
                    updated_at: next_task_revision(now_ms, Some(existing.updated_at)),
                    ..existing
                };
                draft[index] = updated;
                Ok(Mutation::Commit(true))
            },
            &always_current,
        )
        .await
    }

    /// `clearRoutineRetries`: drop every queued retry of a routine.
    pub async fn clear_routine_retries(&self, id: &str) -> Result<(), String> {
        self.update_tasks(
            |draft, now_ms| {
                let Some(task) = draft.iter_mut().find(|task| task.id == id) else {
                    return Ok(Mutation::Skip(()));
                };
                let Some(pending) = task.pending_routine_fires.clone() else {
                    return Ok(Mutation::Skip(()));
                };
                if !pending.iter().any(|fire| fire.retry.is_some()) {
                    return Ok(Mutation::Skip(()));
                }
                let remaining: Vec<PendingRoutineFire> =
                    pending.into_iter().filter(|fire| fire.retry.is_none()).collect();
                task.pending_routine_fires = if remaining.is_empty() { None } else { Some(remaining) };
                task.updated_at = next_task_revision(now_ms, Some(task.updated_at));
                Ok(Mutation::Commit(()))
            },
            &always_current,
        )
        .await
    }

    /// `settleRoutineFire`: drop one settled fire from the pending list.
    pub async fn settle_routine_fire(&self, id: &str, request_id: &str) -> Result<(), String> {
        self.update_tasks(
            |draft, now_ms| {
                let Some(task) = draft.iter_mut().find(|task| task.id == id) else {
                    return Ok(Mutation::Skip(()));
                };
                let Some(pending) = task.pending_routine_fires.clone() else {
                    return Ok(Mutation::Skip(()));
                };
                if !pending.iter().any(|fire| fire.request_id == request_id) {
                    return Ok(Mutation::Skip(()));
                }
                let remaining: Vec<PendingRoutineFire> =
                    pending.into_iter().filter(|fire| fire.request_id != request_id).collect();
                task.pending_routine_fires = if remaining.is_empty() { None } else { Some(remaining) };
                task.updated_at = next_task_revision(now_ms, Some(task.updated_at));
                Ok(Mutation::Commit(()))
            },
            &always_current,
        )
        .await
    }

    /// `runById`: one recorded run by task and run id.
    pub async fn run_by_id(&self, task_id: &str, run_id: &str) -> Option<ScheduledRun> {
        let guard = self.inner.lock().await;
        guard.runs.iter().rev().find(|run| run.task_id == task_id && run.id == run_id).cloned()
    }

    /// Record a finished run (replacing an earlier record with the same id), trim history to 50
    /// per task, and update `lastRunAt`/`lastResult`/`lastError` (TS `recordRun`).
    pub async fn record_run(&self, run: ScheduledRun) -> Result<ScheduledRun, String> {
        self.record_run_if(run, &always_current).await
    }

    /// TS `recordRun(run, isCurrent)`: both the run-file and the task-file publication are
    /// refused once `is_current` stops holding.
    pub async fn record_run_if(
        &self,
        mut run: ScheduledRun,
        is_current: &(dyn Fn() -> bool + Sync),
    ) -> Result<ScheduledRun, String> {
        run.output = run.output.chars().take(STORED_OUTPUT_LIMIT).collect();
        if let Some(err) = &mut run.error {
            *err = err.chars().take(STORED_ERROR_LIMIT).collect();
        }
        let valid_reason = run.result == ScheduledRunResult::Skipped
            && run.skip_reason.as_deref().is_some_and(|reason| {
                matches!(
                    reason,
                    "bot_paused" | "duplicate" | "paused_by_person" | "chat_busy" | "chat_budget" | "too_late"
                )
            });
        if !valid_reason {
            run.skip_reason = None;
        }
        if run.result != ScheduledRunResult::Blocked {
            run.cancelled = None;
        }
        let stored = run.clone();
        self.update_runs(
            |runs| {
                runs.retain(|r| !(r.task_id == stored.task_id && r.id == stored.id));
                runs.push(stored.clone());
                let mut per_task: HashMap<String, usize> = HashMap::new();
                let mut kept = Vec::with_capacity(runs.len());
                for entry in runs.iter().rev() {
                    let count = per_task.entry(entry.task_id.clone()).or_insert(0);
                    if *count < RUNS_PER_TASK {
                        *count += 1;
                        kept.push(entry.clone());
                    }
                }
                kept.reverse();
                *runs = kept;
            },
            is_current,
        )
        .await?;
        self.update_tasks(
            |draft, now_ms| {
                let Some(task) = draft.iter_mut().find(|t| t.id == run.task_id) else {
                    return Ok(Mutation::Skip(()));
                };
                task.last_run_at = Some(run.finished_at);
                task.last_result = Some(run.result);
                task.last_error =
                    if run.result == ScheduledRunResult::Error || run.result == ScheduledRunResult::Blocked {
                        run.error.clone()
                    } else {
                        None
                    };
                task.updated_at = next_task_revision(now_ms, Some(task.updated_at));
                Ok(Mutation::Commit(()))
            },
            is_current,
        )
        .await?;
        Ok(run)
    }

    /// Return recent runs for `task_id` (newest first).
    pub async fn runs(&self, task_id: &str, limit: usize) -> Vec<ScheduledRun> {
        let guard = self.inner.lock().await;
        guard.runs.iter().rev().filter(|r| r.task_id == task_id).take(limit).cloned().collect()
    }

    /// Clear `origin_chat_id` ("Use its own chat" or deleted origin chat).
    pub async fn clear_origin_chat(
        &self,
        id: &str,
        expected_chat_id: Option<&str>,
        expected_updated_at: Option<i64>,
    ) -> Result<Option<ScheduledTask>, String> {
        self.update_tasks(
            |draft, now_ms| {
                let Some(task) = draft.iter_mut().find(|t| t.id == id) else {
                    return Ok(Mutation::Skip(None));
                };
                if let Some(exp) = expected_updated_at
                    && task.updated_at != exp
                {
                    return Err("This automation changed. Refresh it before trying again.".to_owned());
                }
                if let Some(exp_chat) = expected_chat_id
                    && task.origin_chat_id.as_deref() != Some(exp_chat)
                {
                    return Ok(Mutation::Skip(None));
                }
                if task.origin_chat_id.is_none() {
                    return Ok(Mutation::Skip(None));
                }
                task.origin_chat_id = None;
                task.updated_at = next_task_revision(now_ms, Some(task.updated_at));
                Ok(Mutation::Commit(Some(task.clone())))
            },
            &always_current,
        )
        .await
    }

    /// Clear a missing dedicated `chat_id` so the next run can recreate it.
    pub async fn clear_chat_id(&self, id: &str) -> Result<Option<ScheduledTask>, String> {
        self.update_tasks(
            |draft, now_ms| {
                let Some(task) = draft.iter_mut().find(|t| t.id == id) else {
                    return Ok(Mutation::Skip(None));
                };
                task.chat_id = None;
                task.updated_at = next_task_revision(now_ms, Some(task.updated_at));
                Ok(Mutation::Commit(Some(task.clone())))
            },
            &always_current,
        )
        .await
    }

    /// `releaseOriginChat(chatId)`: a deleted chat's tasks go back to their own chats. Returns their ids.
    pub async fn release_origin_chat(&self, chat_id: &str) -> Result<Vec<String>, String> {
        self.release_chat(chat_id, false).await
    }

    /// `releaseMovedChat(chatId)`: a chat moved to another workspace, so every task that posted into
    /// it, or whose own chat it was, lets go of it. Returns their ids.
    pub async fn release_moved_chat(&self, chat_id: &str) -> Result<Vec<String>, String> {
        self.release_chat(chat_id, true).await
    }

    async fn release_chat(&self, chat_id: &str, own_chat: bool) -> Result<Vec<String>, String> {
        self.update_tasks(
            |draft, now_ms| {
                let mut released = Vec::new();
                for task in draft.iter_mut() {
                    let posts = task.origin_chat_id.as_deref() == Some(chat_id);
                    let owns = own_chat && task.chat_id.as_deref() == Some(chat_id);
                    if !posts && !owns {
                        continue;
                    }
                    if posts {
                        task.origin_chat_id = None;
                    }
                    if owns {
                        task.chat_id = None;
                    }
                    task.updated_at = next_task_revision(now_ms, Some(task.updated_at));
                    released.push(task.id.clone());
                }
                Ok(if released.is_empty() { Mutation::Skip(released) } else { Mutation::Commit(released) })
            },
            &always_current,
        )
        .await
    }

    /// Detach a chat that moved to a different workspace from any task posting into it or owning it.
    pub async fn detach_moved_chat(&self, chat_id: &str, new_workspace_id: Option<&str>) -> Result<usize, String> {
        self.update_tasks(
            |draft, now_ms| {
                let mut touched = 0usize;
                for task in draft.iter_mut() {
                    if task.workspace_id.as_deref() == new_workspace_id {
                        continue;
                    }
                    let mut changed = false;
                    if task.origin_chat_id.as_deref() == Some(chat_id) {
                        task.origin_chat_id = None;
                        changed = true;
                    }
                    if task.chat_id.as_deref() == Some(chat_id) {
                        task.chat_id = None;
                        changed = true;
                    }
                    if changed {
                        task.updated_at = next_task_revision(now_ms, Some(task.updated_at));
                        touched += 1;
                    }
                }
                Ok(if touched > 0 { Mutation::Commit(touched) } else { Mutation::Skip(0) })
            },
            &always_current,
        )
        .await
    }

    /// Load tasks from raw JSON array, quarantining invalid/unsafe definitions instead of failing startup,
    /// and migrating legacy provider IDs (`gemini` -> `google`, `azure` -> `azure-openai`).
    pub fn from_raw_json(raw_tasks: &[serde_json::Value], now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>) -> Self {
        let store = Self::in_memory(now);
        let (valid_tasks, unreadable) = load_stored_tasks(raw_tasks, (store.now)());
        if let Ok(mut guard) = store.inner.try_lock() {
            guard.tasks = valid_tasks;
            guard.unreadable = unreadable;
        }
        store
    }
}

/// TS `normalizeStoredTask` on every read: parse each stored task, migrate legacy provider IDs and
/// quarantine (pause with a reason) an invalid cron, an out-of-boundary task, or a script task
/// with no reviewed script, instead of failing startup.
/// Also returns the stored entries no task could be read from, which writes keep (TS mutates the
/// raw stored array, so they are never lost).
fn load_stored_tasks(raw_tasks: &[serde_json::Value], now_ms: i64) -> (Vec<ScheduledTask>, Vec<serde_json::Value>) {
    let mut valid_tasks = Vec::new();
    let mut unreadable = Vec::new();
    for item in raw_tasks {
        let Ok(mut task) = serde_json::from_value::<ScheduledTask>(item.clone()) else {
            unreadable.push(item.clone());
            continue;
        };
        // TS `normalizeStoredTask` does not migrate provider identities: `list()` does that on
        // every read through `resolveProviderId`.
        // Quarantine invalid cron (unless trigger task), project+MCP overlap, or unpinned assistant.
        let mut quarantine_reason: Option<String> = None;
        if task.trigger.is_none() && next_scheduled_run(&task.cron, &task.timezone, now_ms).is_err() {
            quarantine_reason = Some("Invalid cron schedule.".to_owned());
        }
        if let Err(err) = assert_assistant_schedule_execution_boundary(&ScheduledTaskExecutionBoundary {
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
        }) {
            quarantine_reason = Some(err);
        }
        if scheduled_task_script_name(&task).is_some() && task.script_binding.is_none() {
            quarantine_reason = Some(SCRIPT_REVIEW_REQUIRED.to_owned());
        }
        if let Some(reason) = quarantine_reason {
            task.enabled = false;
            task.next_run_at = None;
            task.last_error = Some(reason);
        }
        valid_tasks.push(task);
    }
    (valid_tasks, unreadable)
}
