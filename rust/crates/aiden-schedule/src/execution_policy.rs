//! Scheduled LLM execution policy and runner boundary.
//!
//! Mirrors `main/services/scheduled-generation-policy.ts` and the policy surface of
//! `main/services/schedule-execution.ts`.

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;

use crate::chat_delivery::{AgentNoticePost, AgentNoticeTone, AgentNoticeV1, scheduled_task_notice_text};
use crate::guard::{scheduled_task_allows_web_search, scheduled_task_generation_mode};
use crate::presentation::format_scheduled_task_cadence;
use crate::types::{ScheduledRun, ScheduledRunResult, ScheduledTask, ScheduledTaskPermission};

pub const SCHEDULE_TOOL_NAME: &str = "schedule_task";

/// Tools gated by approval / full permission (matching `APPROVAL_TOOL_NAMES` in `coding-tools.ts`).
pub const APPROVAL_TOOL_NAMES: &[&str] =
    &["write_file", "edit_file", "delete_file", "run_command", "git_commit", "git_push"];

/// Every tool an approved project automation (`assistant-automation`) may be offered: the
/// folder-scoped coding tools, and nothing ambient.
pub const PROJECT_AUTOMATION_TOOL_NAMES: &[&str] =
    &["edit_file", "glob", "grep", "list_dir", "read_file", "run_command", "write_file"];

/// Tools no scheduled run is offered, whatever its task: the project and connector listings belong
/// to `schedule_task` (`allowScheduling`), and nobody is there to watch Computer Use or a helper
/// (`scheduledGenerationSurface`: `allowComputerUse: false`, `allowSubagents: false`). The tools that
/// operate Aiden, git and pull requests included, need a chat turn that may schedule
/// (`declaresAppTools`), so a read-only task never reaches one that changes something. The last group
/// belongs to ordinary chats (`usageSource === "chat"` in `llm-client.ts`): it runs commands, starts
/// chats, reads the web or makes promises for later, past what the task was granted.
const SCHEDULED_RUN_WITHHELD_TOOL_NAMES: &[&str] = &[
    SCHEDULE_TOOL_NAME,
    crate::project_tool::LIST_PROJECTS_TOOL_NAME,
    "list_mcp_servers",
    crate::mcp_push::events_tool::LIST_MCP_EVENTS_TOOL_NAME,
    "computer_use",
    "form_fill",
    "subagent",
    "aiden_help",
    "aiden_get_state",
    "aiden_show_controls",
    "aiden_open",
    "aiden_set_preference",
    "aiden_manage_mcp",
    "aiden_manage_providers",
    "aiden_manage_chats",
    "aiden_manage_workspaces",
    "aiden_bots",
    "aiden_propose_skill",
    "aiden_propose_automation",
    "aiden_system_proposals",
    "aiden_usage",
    "aiden_window",
    "aiden_voice",
    "terminal_panel",
    "create_images_studio",
    "aiden_git",
    "pull_request",
    "background_job",
    "follow_pull_request",
    "check_back",
    "child_chats",
    "propose_goal",
    "web_fetch",
    "workspace_artifact",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerationParams {
    pub mode: Option<String>,
    pub provider_id: String,
    pub model: String,
    pub chat_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerationOptions {
    pub permission: ScheduledTaskPermission,
    pub exclude_tool_names: BTreeSet<String>,
    pub allow_computer_use: bool,
    pub allow_subagents: bool,
    pub allow_mcp_tools: bool,
    pub mcp_server_ids: Vec<String>,
    pub provider_fingerprint: Option<String>,
    pub keep_chat_model: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerationModelMeta {
    pub provider_id: Option<String>,
    pub model: Option<String>,
}

/// Model metadata attached when saving a generated message. When `keep_chat_model` is true,
/// the chat's stored model selection is left untouched.
pub fn generation_model_meta(provider_id: &str, model: &str, keep_chat_model: bool) -> GenerationModelMeta {
    if keep_chat_model {
        GenerationModelMeta { provider_id: None, model: None }
    } else {
        GenerationModelMeta { provider_id: Some(provider_id.to_string()), model: Some(model.to_string()) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GenerationFinish {
    Done { content: String, cancelled_by_user_stop: bool },
    Error { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalyticsEvent {
    pub event: String,
    pub result: Option<String>,
    pub origin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionChatRecord {
    pub id: String,
    pub workspace_id: Option<String>,
    pub provider_id: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionAppendedMessage {
    pub chat_id: String,
    pub role: String,
    pub content: String,
    pub model: Option<String>,
    pub notice: Option<AgentNoticeV1>,
    pub meta: GenerationModelMeta,
}

#[async_trait]
pub trait ScheduleExecutionPorts: Send + Sync {
    async fn web_search_ready(&self) -> Result<bool, String>;
    async fn get_chat(&self, chat_id: &str) -> Option<ExecutionChatRecord>;
    async fn ensure_own_chat(&self, task: &ScheduledTask) -> Result<String, String>;
    async fn append_message(&self, msg: ExecutionAppendedMessage) -> Result<(), String>;
    async fn start_generation(
        &self,
        params: GenerationParams,
        options: GenerationOptions,
    ) -> Result<GenerationFinish, String>;
    fn emit_analytics(&self, event: AnalyticsEvent);
}

pub async fn build_scheduled_generation_options(
    task: &ScheduledTask,
    ports: &dyn ScheduleExecutionPorts,
    keep_chat_model: bool,
) -> GenerationOptions {
    let mut exclude = BTreeSet::new();
    exclude.insert(SCHEDULE_TOOL_NAME.to_string());

    if task.permission == ScheduledTaskPermission::ReadOnly {
        for name in APPROVAL_TOOL_NAMES {
            exclude.insert((*name).to_string());
        }
    }

    let allow_web_search =
        if scheduled_task_allows_web_search(task.mode, task.execution_profile.as_deref(), task.web_search_enabled) {
            ports.web_search_ready().await.unwrap_or(false)
        } else {
            false
        };
    if !allow_web_search {
        exclude.insert("web_search".to_string());
    }

    let mcp_server_ids = if task.permission == ScheduledTaskPermission::Full && task.workspace_id.is_none() {
        task.mcp_server_ids.clone().unwrap_or_default()
    } else {
        Vec::new()
    };
    let allow_mcp_tools = !mcp_server_ids.is_empty();

    GenerationOptions {
        permission: task.permission,
        exclude_tool_names: exclude,
        allow_computer_use: false,
        allow_subagents: false,
        allow_mcp_tools,
        mcp_server_ids,
        provider_fingerprint: task.provider_fingerprint.clone(),
        keep_chat_model,
    }
}

pub struct ScheduleExecution {
    ports: Arc<dyn ScheduleExecutionPorts>,
}

impl ScheduleExecution {
    pub fn new(ports: Arc<dyn ScheduleExecutionPorts>) -> Self {
        Self { ports }
    }

    pub async fn run(&self, task: &ScheduledTask) -> Result<ScheduledRun, String> {
        let provider_id = task
            .provider_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "Choose a model before running this scheduled task.".to_string())?;
        let model = task
            .model
            .clone()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "Choose a model before running this scheduled task.".to_string())?;

        let (chat_id, in_origin_chat) = match &task.origin_chat_id {
            Some(origin_id) => match self.ports.get_chat(origin_id).await {
                Some(chat) if task.workspace_id.is_some() && chat.workspace_id == task.workspace_id => (chat.id, true),
                _ => (self.ports.ensure_own_chat(task).await?, false),
            },
            None => (self.ports.ensure_own_chat(task).await?, false),
        };

        let keep_chat_model = in_origin_chat;
        let options = build_scheduled_generation_options(task, self.ports.as_ref(), keep_chat_model).await;
        let mode = scheduled_task_generation_mode(task.execution_profile.as_deref(), task.workspace_id.as_deref())
            .map(str::to_string);

        if in_origin_chat {
            let cadence = format_scheduled_task_cadence(&task.cron, &task.timezone);
            let notice_post = AgentNoticePost {
                chat_id: chat_id.clone(),
                notice: AgentNoticeV1::new(
                    "schedule",
                    AgentNoticeTone::Info,
                    format!("Scheduled task: {}", task.name),
                    &cadence,
                ),
                text: scheduled_task_notice_text(task, &cadence, None),
                wake: true,
            };
            self.ports
                .append_message(ExecutionAppendedMessage {
                    chat_id: notice_post.chat_id,
                    role: "user".to_string(),
                    content: notice_post.text,
                    model: None,
                    notice: Some(notice_post.notice),
                    meta: GenerationModelMeta { provider_id: None, model: None },
                })
                .await?;
        }

        let params = GenerationParams {
            mode,
            provider_id: provider_id.clone(),
            model: model.clone(),
            chat_id: Some(chat_id.clone()),
        };

        self.ports.emit_analytics(AnalyticsEvent {
            event: "chat_message_sent".to_string(),
            result: None,
            origin: Some("schedule".to_string()),
        });

        let finish = self.ports.start_generation(params, options).await?;
        match finish {
            GenerationFinish::Done { content, cancelled_by_user_stop } => {
                if cancelled_by_user_stop {
                    Ok(ScheduledRun {
                        id: "run-1".to_string(),
                        task_id: task.id.clone(),
                        started_at: 1,
                        finished_at: 2,
                        result: ScheduledRunResult::Blocked,
                        output: content,
                        error: None,
                        chat_id: None,
                        cancelled: Some(true),
                        skip_reason: None,
                        by_hand: None,
                    })
                } else {
                    self.ports
                        .append_message(ExecutionAppendedMessage {
                            chat_id,
                            role: "assistant".to_string(),
                            content: content.clone(),
                            model: Some(model.clone()),
                            notice: None,
                            meta: generation_model_meta(&provider_id, &model, keep_chat_model),
                        })
                        .await?;
                    self.ports.emit_analytics(AnalyticsEvent {
                        event: "scheduled_task_ran".to_string(),
                        result: Some("success".to_string()),
                        origin: None,
                    });
                    Ok(ScheduledRun {
                        id: "run-1".to_string(),
                        task_id: task.id.clone(),
                        started_at: 1,
                        finished_at: 2,
                        result: ScheduledRunResult::Success,
                        output: content,
                        error: None,
                        chat_id: None,
                        cancelled: None,
                        skip_reason: None,
                        by_hand: None,
                    })
                }
            }
            GenerationFinish::Error { message } => {
                let is_blocked = message.to_ascii_lowercase().contains("blocked");
                self.ports.emit_analytics(AnalyticsEvent {
                    event: "scheduled_task_ran".to_string(),
                    result: Some("failed".to_string()),
                    origin: None,
                });
                Ok(ScheduledRun {
                    id: "run-1".to_string(),
                    task_id: task.id.clone(),
                    started_at: 1,
                    finished_at: 2,
                    result: if is_blocked { ScheduledRunResult::Blocked } else { ScheduledRunResult::Error },
                    output: String::new(),
                    error: Some(message),
                    chat_id: None,
                    cancelled: None,
                    skip_reason: None,
                    by_hand: None,
                })
            }
        }
    }
}

/// TS `ScheduledGenerationToolPolicy` (`scheduled-generation-policy.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledGenerationToolPolicy {
    pub exclude_tool_names: BTreeSet<String>,
    pub allow_mcp_tools: bool,
    /// `None` = every configured server (a legacy full task); `Some(ids)` = exactly these.
    pub mcp_server_ids: Option<Vec<String>>,
    pub mcp_server_bindings: Option<Vec<crate::types::ScheduledMcpServerBinding>>,
    pub provider_fingerprint: Option<String>,
    /// `scheduledTaskGenerationMode`: `assistant-automation` or `assistant-unattended` for a task
    /// the Assistant made, `None` for an ordinary scheduled run.
    pub mode: Option<&'static str>,
}

impl ScheduledGenerationToolPolicy {
    /// Whether the run may be offered the built-in tool `name` (`assembleAgentTools`). The two
    /// Assistant modes are positive allowlists: a project automation gets the folder's coding tools
    /// only, and a global one gets no built-in tool at all (only its approved MCP servers).
    pub fn offers_tool(&self, name: &str) -> bool {
        let in_mode = match self.mode {
            Some("assistant-automation") => PROJECT_AUTOMATION_TOOL_NAMES.contains(&name),
            Some(_) => false,
            None => true,
        };
        in_mode && !SCHEDULED_RUN_WITHHELD_TOOL_NAMES.contains(&name) && !self.exclude_tool_names.contains(name)
    }

    /// Project and connector scopes are separate, so data from an outside service never reaches
    /// the tools that change a project.
    pub fn assert_scopes(&self) -> Result<(), String> {
        let connectors = self.allow_mcp_tools || self.mcp_server_ids.as_ref().is_some_and(|ids| !ids.is_empty());
        if self.mode == Some("assistant-automation") && connectors {
            return Err("Assistant project automations cannot use MCP connectors.".to_owned());
        }
        Ok(())
    }
}

/// TS `scheduledGenerationToolPolicy(task, webSearchAvailability)`: a scheduled run never
/// creates further schedules; `web_search` only with an explicit grant and a ready provider
/// (fail-closed); a read-only task withholds every approval tool; MCP only for a full task with
/// servers bound (or a legacy full task that predates per-task server lists).
pub fn scheduled_generation_tool_policy(
    task: &ScheduledTask,
    web_search_ready: impl FnOnce() -> Result<bool, String>,
) -> ScheduledGenerationToolPolicy {
    let mut excluded = BTreeSet::from([SCHEDULE_TOOL_NAME.to_string()]);
    let web_search_ready =
        scheduled_task_allows_web_search(task.mode, task.execution_profile.as_deref(), task.web_search_enabled)
            && web_search_ready().unwrap_or(false);
    if !web_search_ready {
        excluded.insert("web_search".to_string());
    }
    if task.permission == ScheduledTaskPermission::ReadOnly {
        for name in APPROVAL_TOOL_NAMES {
            excluded.insert((*name).to_string());
        }
    }
    let legacy_all_mcp = task.mcp_server_ids.is_none()
        && task.execution_profile.is_none()
        && task.permission == ScheduledTaskPermission::Full;
    let mcp_server_ids = match &task.mcp_server_ids {
        Some(ids) => Some(ids.clone()),
        None if legacy_all_mcp => None,
        None => Some(Vec::new()),
    };
    let allow_mcp_tools = task.permission == ScheduledTaskPermission::Full
        && (legacy_all_mcp || mcp_server_ids.as_ref().is_some_and(|ids| !ids.is_empty()));
    ScheduledGenerationToolPolicy {
        exclude_tool_names: excluded,
        allow_mcp_tools,
        mcp_server_ids,
        mcp_server_bindings: task.mcp_server_bindings.clone(),
        provider_fingerprint: task.provider_fingerprint.clone(),
        mode: scheduled_task_generation_mode(task.execution_profile.as_deref(), task.workspace_id.as_deref()),
    }
}
