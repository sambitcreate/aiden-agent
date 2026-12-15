#![forbid(unsafe_code)]
#![allow(clippy::too_many_arguments, clippy::type_complexity)]
//! Bot routine event sources, Composio calendar/source inspection, iMCP mail host, and connector watches.

pub mod after_run;
pub mod composio_calendar_call_diagnostics;
pub mod composio_calendar_contract;
pub mod composio_calendar_host;
pub mod composio_calendar_host_port;
pub mod composio_calendar_output_compatibility;
pub mod composio_calendar_output_schema;
pub mod composio_calendar_page_diagnostics;
pub mod composio_calendar_read_check;
pub mod composio_calendar_transport;
pub mod composio_inspection_access;
pub mod composio_inspection_file;
mod composio_settings_action;
pub mod composio_settings_calendar_check;
pub mod composio_settings_inspection;
pub mod composio_source_inspection;
pub mod composio_watch_inspection_handler;
pub mod connector_bindings;
pub mod connector_calendar_policy;
pub mod connector_operation;
pub mod connector_service;
pub mod connector_source_admission;
pub mod connector_text;
pub mod connector_types;
pub mod connector_watch_composio;
pub mod connector_watch_composio_probe;
pub mod connector_watch_handler;
pub mod connector_watch_imcp;
pub mod connector_watch_startup;
pub mod dispatcher;
pub mod folder_watch;
pub mod foreground_composio_settings_client;
pub mod imcp_mail_host;
pub mod mcp_inventory;
pub mod own_writes;
pub mod runner;
pub mod runtime_scope;
pub mod schema_validator;
pub mod store;
mod tasks;
pub mod url_watch_authority;
pub mod util;
pub mod watch;
pub mod watch_sources;
pub mod webhook;
