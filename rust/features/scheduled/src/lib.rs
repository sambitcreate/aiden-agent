//! Rune UI feature crate for Scheduled tasks, Settings → Storage,
//! Settings → Scheduled tasks, and Settings → Connections → Apps using Aiden.

#![forbid(unsafe_code)]

pub mod bot_routines_section;
pub mod chat_task_chips;
pub mod editor;
// P1-SCHEDULE-UI: declare `editor_triggers` again once it compiles (FINALS FIRST).
pub mod editor_validation;
pub mod host;
pub mod mcp_apps_page;
pub mod notification_settings;
pub mod settings_page;
pub mod storage_page;
pub mod task_view;

pub use host::{
    KeepAwakeStatusView, ScheduledFilterTab, ScheduledLook, ScheduledSettingsHost, ScheduledSettingsPageState,
    ScheduledViewHost, ScheduledViewState,
};
