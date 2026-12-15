//! Core scheduled-task types matching `renderer/shared/ipc-chat-schedule-contracts.ts`
//! and `main/services/types.ts`.

use serde::{Deserialize, Serialize};

use crate::trigger::ScheduledTaskTrigger;

/// Execution mode for a scheduled task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScheduledTaskMode {
    Llm,
    Script,
}

impl ScheduledTaskMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Llm => "llm",
            Self::Script => "script",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "llm" => Some(Self::Llm),
            "script" => Some(Self::Script),
            _ => None,
        }
    }
}

/// Unattended permission tier for a scheduled task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScheduledTaskPermission {
    ReadOnly,
    Full,
}

impl ScheduledTaskPermission {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::Full => "full",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "read-only" => Some(Self::ReadOnly),
            "full" => Some(Self::Full),
            _ => None,
        }
    }
}

/// Exact MCP server binding pinned at approval time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledMcpServerBinding {
    pub id: String,
    pub fingerprint: String,
}

/// Reviewed filesystem identity for a script file or directory root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledScriptIdentity {
    pub path: String,
    pub device: String,
    pub inode: String,
}

/// Reviewed script binding persisted on a script task or script-watch task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledScriptBinding {
    pub version: u32,
    pub environment: String,
    pub location: String,
    pub selection: String,
    pub root: ScheduledScriptIdentity,
    pub file: ScheduledScriptIdentity,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<ScheduledScriptIdentity>,
}

/// Frequency-first schedule a Bot routine was created from (`BotRoutineSchedule`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum BotRoutineSchedule {
    Once { date: String, time: String },
    Daily { time: String },
    Weekdays { time: String },
    Weekly { days: Vec<u8>, time: String },
    Monthly { day: u8, time: String },
}

/// A Bot's own wake-up marker (`BotWakeUpMarker`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotWakeUpMarker {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
    pub set_at: i64,
}

/// Private host occurrence facts captured when a routine fire was claimed (`BotRoutineTiming`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineTiming {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled_for: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
}

/// A delayed retry of a failed routine fire (`pendingRoutineFires[].retry`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineRetry {
    pub failed_run_id: String,
    pub attempt: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_tool_free: Option<bool>,
}

/// A claimed Bot fire awaiting a durable run receipt and delivery handoff.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRoutineFire {
    pub fire_time: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_timing: Option<BotRoutineTiming>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observe_only: Option<bool>,
    pub request_id: String,
    pub prompt: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<RoutineRetry>,
}

/// Result of a single scheduled task run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScheduledRunResult {
    Success,
    Error,
    Skipped,
    Blocked,
    Silent,
}

impl ScheduledRunResult {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Error => "error",
            Self::Skipped => "skipped",
            Self::Blocked => "blocked",
            Self::Silent => "silent",
        }
    }
}

fn default_true() -> bool {
    true
}

/// Persisted scheduled task record (`schedules.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTask {
    pub id: String,
    pub name: String,
    /// TS `enabled: task.enabled !== false`: a stored task without the flag is on.
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub mode: ScheduledTaskMode,
    pub cron: String,
    pub timezone: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_binding: Option<ScheduledScriptBinding>,
    pub permission: ScheduledTaskPermission,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_server_ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_server_bindings: Option<Vec<ScheduledMcpServerBinding>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_profile: Option<String>,
    #[serde(default)]
    pub web_search_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin_chat_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger: Option<ScheduledTaskTrigger>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    /// Frequency-first schedule a Bot routine was created from; `cron` is derived from it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub routine_schedule: Option<BotRoutineSchedule>,
    /// A claimed Bot fire awaiting a durable run receipt and delivery handoff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_routine_fires: Option<Vec<PendingRoutineFire>>,
    /// When a Bot routine was last turned back on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled_at: Option<i64>,
    /// The Bot proposal an accepted routine came from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_proposal_id: Option<String>,
    /// Main-owned: a one-time routine the Bot set for itself with `wake_up`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wake_up: Option<BotWakeUpMarker>,
    /// TS `notify: task.notify !== false`: a stored task without the flag keeps notifications on.
    #[serde(default = "default_true")]
    pub notify: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_result: Option<ScheduledRunResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// TS `failurePausedAt`: when this chat task was last paused after repeated failures, or turned
    /// back on. Failed runs started at or before it don't count toward the next pause.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_paused_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Default for ScheduledTask {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            enabled: true,
            mode: ScheduledTaskMode::Llm,
            cron: String::new(),
            timezone: "UTC".to_string(),
            next_run_at: None,
            last_run_at: None,
            workspace_id: None,
            provider_id: None,
            model: None,
            provider_fingerprint: None,
            prompt: None,
            script: None,
            script_binding: None,
            permission: ScheduledTaskPermission::ReadOnly,
            mcp_server_ids: None,
            mcp_server_bindings: None,
            execution_profile: None,
            web_search_enabled: false,
            chat_id: None,
            origin_chat_id: None,
            trigger: None,
            bot_id: None,
            routine_schedule: None,
            pending_routine_fires: None,
            enabled_at: None,
            source_proposal_id: None,
            wake_up: None,
            notify: true,
            last_result: None,
            last_error: None,
            failure_paused_at: None,
            created_at: 0,
            updated_at: 0,
        }
    }
}

/// Input payload for creating or updating a scheduled task.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTaskInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    pub mode: Option<ScheduledTaskMode>,
    pub cron: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_selection: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_binding: Option<ScheduledScriptBinding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission: Option<ScheduledTaskPermission>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_server_ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_server_bindings: Option<Vec<ScheduledMcpServerBinding>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_search_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin_chat_id: Option<String>,
    /// `None` = keep existing, `Some(None)` = clear trigger, `Some(Some(t))` = set trigger.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger: Option<Option<ScheduledTaskTrigger>>,
    /// Main-owned Bot routine owner. Renderer mutations cannot set this field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    /// Main-owned Bot routine schedule; when set, `cron` is derived from it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub routine_schedule: Option<BotRoutineSchedule>,
    /// Main-owned: the Bot proposal this routine was accepted from. Set once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_proposal_id: Option<String>,
    /// Main-owned: the Bot set this one-time routine for itself. Set once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wake_up: Option<BotWakeUpMarker>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notify: Option<bool>,
}

/// Persisted scheduled run history entry (`schedule-runs.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledRun {
    pub id: String,
    pub task_id: String,
    pub started_at: i64,
    pub finished_at: i64,
    pub result: ScheduledRunResult,
    pub output: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cancelled: Option<bool>,
    /// TS `reason` (`ScheduledRunSkipReason`), e.g. `too_late`. Stored as `reason` like TS
    /// (`skipReason` is a forbidden Remote wire key); older Rust builds wrote `skipReason`.
    #[serde(rename = "reason", alias = "skipReason", skip_serializing_if = "Option::is_none")]
    pub skip_reason: Option<String>,
    /// TS `byHand: true`: a run someone started by hand (Run now), so its failure never counts
    /// toward the automatic pause after repeated failures.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_hand: Option<bool>,
}

/// Global scheduled-task settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTaskSettings {
    pub enabled: bool,
    pub default_mode: ScheduledTaskMode,
    pub default_permission: ScheduledTaskPermission,
    pub default_mcp_enabled: bool,
    pub default_notify: bool,
    pub default_timezone: String,
    pub chat_check_backs: bool,
    pub keep_awake_while_working: bool,
}

impl Default for ScheduledTaskSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            default_mode: ScheduledTaskMode::Llm,
            default_permission: ScheduledTaskPermission::ReadOnly,
            default_mcp_enabled: false,
            default_notify: true,
            default_timezone: "UTC".to_owned(),
            chat_check_backs: true,
            keep_awake_while_working: true,
        }
    }
}
