//! Parity test harness for `aiden-bot-routine-events`.

#![forbid(unsafe_code)]
#![allow(
    clippy::disallowed_methods,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::result_large_err,
    clippy::explicit_auto_deref,
    clippy::redundant_closure,
    clippy::needless_return,
    clippy::map_identity,
    clippy::collapsible_if,
    clippy::manual_contains,
    clippy::useless_conversion,
    clippy::type_complexity,
    clippy::clone_on_copy,
    clippy::await_holding_lock,
    clippy::useless_vec,
    clippy::let_underscore_must_use,
    unused_imports,
    unused_variables,
    unused_mut,
    unused_assignments
)]

mod composio_calendar_contract;
mod composio_calendar_host;
mod composio_calendar_read_check;
mod composio_calendar_transport;
mod composio_inspection_file;
mod composio_settings_calendar_check;
mod composio_settings_inspection;
mod composio_source_inspection;
mod connector_bindings;
mod connector_service;
mod connector_watch_composio;
mod connector_watch_composio_probe;
mod connector_watch_imcp;
mod events;
mod imcp_mail_host;
mod routine_claims;
mod support;
mod watch;
mod webhook_body;
