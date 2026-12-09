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
    }
}
