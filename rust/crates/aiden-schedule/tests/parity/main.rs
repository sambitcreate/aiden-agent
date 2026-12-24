//! Parity test suite for `aiden-schedule`.

#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod aiden_remote_approval_schedule;
mod aiden_remote_schedules;
mod automation_runtime_contract;
mod codemode_checks;
mod codemode_scan;
mod codemode_triggers;
mod mcp_push_and_gate;
mod mcp_push_events;
mod precheck_runs;
mod project_tool;
mod schedule_chat_delivery;
mod schedule_execution_tool_policy;
mod schedule_guard;
mod schedule_notification;
mod schedule_script;
mod schedule_service_core;
mod schedule_store;
mod schedule_tool;
mod schedule_tool_enhancements;
mod scheduled_chat_creation;
mod scheduled_settings_core;
mod scheduled_task_application_service;
mod scheduled_task_triggers;
mod scheduled_tasks_parse;
mod shared_storage;
mod wall_clock;
mod workspace_schedule_restoration;
