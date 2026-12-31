//! Scheduled tasks core crate (`aiden-schedule`).
//!
//! Ports the scheduled-task store, cron evaluator, safety guard, trigger validation,
//! notification delivery, settings patch, restoration guard, chat creation claim,
//! and Remote schedule projections.

#![forbid(unsafe_code)]

pub mod application;
pub mod assistant_tool;
pub mod bot_delivery;
pub mod bot_routine;
pub mod chat_creation;
pub mod chat_delivery;
pub mod codemode;
pub mod codemode_triggers;
pub mod connector_discovery;
pub mod connector_trigger;
pub mod cron;
pub mod execution;
pub mod execution_policy;
pub mod failure_text;
pub mod guard;
pub mod link_trigger;
pub mod mcp_events;
pub mod mcp_push;
pub mod notification;
pub mod notification_gate;
pub mod parse;
pub mod precheck;
pub mod presentation;
pub mod project_tool;
pub mod remote_approval;
pub mod remote_schedules;
pub mod restoration;
pub mod resume_wake;
pub mod run_ledger;
pub mod script;
pub mod server_requests;
pub mod service;
pub mod settings;
pub mod store;
pub mod store_validation;
pub mod task_file;
pub mod tool;
pub mod tool_options;
pub mod trigger;
pub mod trigger_book;
pub mod triggers_runtime;
pub mod types;
pub mod tz;
pub mod wall_clock;

pub use chat_creation::{ScheduledChatCreateError, create_scheduled_chat_claim};
pub use connector_trigger::{
    CalendarWatchBaseline, ConnectorCheckOutcome, ConnectorWatchBaseline, ConnectorWatchBinding, ConnectorWatchItem,
    TaskConnectorBaseline, TaskConnectorPorts, TaskConnectorSource, TaskConnectorTriggers, compare_imcp_watch,
    connector_binding_matches_condition, task_connector_authority,
};
pub use cron::{
    CronExpression, MIN_CHAT_TASK_INTERVAL_MS, assert_chat_task_cadence, next_scheduled_run, next_scheduled_runs,
};
pub use execution::{
    ScheduleExecutionSink, ScheduleRunDelivery, ScheduledExecutionOptions, ScheduledTaskExecution,
    scheduled_task_ran_props,
};
pub use guard::{
    ASSISTANT_SCHEDULE_EXECUTION_PROFILE, ProviderBindingInput, SCHEDULED_TASK_MCP_SERVER_ID_LIMIT,
    SCHEDULED_TASK_MCP_SERVER_LIMIT, ScheduledTaskExecutionBoundary, assert_assistant_schedule_execution_boundary,
    assert_safe_scheduled_prompt, assert_scheduled_generation_provider, assert_scheduled_provider_fingerprint,
    is_silent_assistant_schedule_response, recommended_scheduled_permission, scheduled_provider_fingerprint,
    scheduled_task_allows_web_search, scheduled_task_generation_mode, validate_scheduled_mcp_server_ids,
};
pub use notification::{
    ScheduledNotificationDependencies, ScheduledNotificationErrorStage, ScheduledNotificationHandle,
    ScheduledNotificationWarn, notify_scheduled_run, show_scheduled_notification,
    show_scheduled_notification_with_navigation,
};
pub use parse::{optional_string, parse_scheduled_task_input, required_string};
pub use presentation::{format_scheduled_task_cadence, scheduled_task_enabled_after_approval};
pub use remote_approval::{
    AIDEN_REMOTE_APPROVAL_SCHEDULE_CADENCE_LIMIT, AIDEN_REMOTE_APPROVAL_SCHEDULE_TEXT_LIMIT,
    AidenRemoteApprovalSchedule, approval_schedule_card, parse_aiden_remote_approval_schedule, safe_approval_text,
};
pub use remote_schedules::{
    AidenRemoteKeepAwakeStatus, AidenRemoteNotificationProjection, AidenRemoteRunAccepted, AidenRemoteRunProjection,
    AidenRemoteScheduleService, AidenRemoteScheduledTaskProjection, PreparedScriptSelection, RemoteKeepAwakeHost,
    RemoteMcpServerItem, RemoteScheduleAppPort, RemoteScheduleError, RemoteScheduledSettingsView, ResolvedRemoteModel,
    RevisionedSettings, redact_remote_summary, remote_keep_awake_revision, remote_scheduled_settings_revision,
    scheduled_settings_revision, scheduled_task_revision,
};
pub use restoration::{WorkspaceScheduleRestorationControl, with_workspace_schedule_restoration};
pub use settings::{
    SCHEDULED_DAILY_NOTIFICATION_LIMIT_MAX, ScheduledSettingsPatch, parse_scheduled_daily_notification_limit,
    parse_scheduled_quiet_hours, scheduled_settings_patch,
};
pub use store::{RuntimePatch, SCRIPT_REVIEW_REQUIRED, ScheduleStore};
pub use trigger::{
    ConnectorWatchCondition, SCHEDULED_TASK_CONNECTOR_INTERVALS, SCHEDULED_TASK_WATCH_INTERVALS,
    ScheduledTaskCodemodePrecheck, ScheduledTaskCodemodeTestResult, ScheduledTaskConnectorSourceLabels,
    ScheduledTaskLinkFilter, ScheduledTaskTrigger, ScheduledTaskWatchSource, TASK_CONNECTOR_NEEDS_SOURCE,
    format_scheduled_task_trigger_label, format_watch_interval, is_private_ip_address, is_private_watch_address,
    parse_scheduled_task_precheck, parse_scheduled_task_trigger, parse_watch_url, validate_script_name,
};
pub use trigger_book::{
    EventReceipt, FileTriggerBookPersistence, MemoryTriggerBookPersistence, ScheduledTaskTriggerStore,
    TaskTriggerRoutine, TriggerBook, TriggerBookPersistence, TriggerBookTasks, reconcile_task_trigger_book,
};
pub use types::{
    ScheduledCodemodeBinding, ScheduledMcpServerBinding, ScheduledRun, ScheduledRunResult, ScheduledScriptBinding,
    ScheduledScriptIdentity, ScheduledTask, ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission,
    ScheduledTaskQuietHours, ScheduledTaskSettings,
};
pub use tz::{system_timezone, validate_timezone, year_in_timezone};
