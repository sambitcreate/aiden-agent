//! Bots foundation stores and domain services (v0.5).
//!
//! Headless crate feeding Wave H2 (`aiden-bots`): Bot identity, pause and avatar stores,
//! capabilities, messages, memory, plans, open work, rules, peers, issues, learning, skills,
//! wake-ups, health, delivery, settings changes, workspace chats and routine helpers.
#![forbid(unsafe_code)]

pub mod application_service;
pub mod avatar_store;
pub mod bot_chat_store;
pub mod bot_store;
pub mod browser;
pub mod capability;
pub mod capability_key_store;
pub mod capability_lease;
pub mod capability_migration_seal;
pub mod commitments;
pub mod connection_dismissals;
pub mod connection_setup;
pub mod delivery;
pub mod file_tool_router;
pub mod folder_grant_journal;
pub mod generation_preparation;
pub mod health;
pub mod health_preflight;
pub mod inbound_attachment;
pub mod inbound_attachment_inbox;
pub mod inbox_projection;
pub mod ingress;
pub mod issues;
mod js_regex;
mod json_file;
pub mod learning;
pub mod lessons;
pub mod lifecycle_journal;
pub mod managed_workspace;
pub mod mcp_inventory;
pub mod memory;
pub mod messages;
pub mod mutation_gate;
pub mod open_work;
pub mod pause_store;
pub mod peers;
pub mod plans;
mod private_files;
pub mod routine_failure;
pub mod routine_label;
pub mod routine_models;
pub mod routine_notes;
pub mod routine_notifications;
pub mod routine_proposals;
pub mod routine_recovery;
pub mod routine_reflection;
pub mod routine_trigger;
pub mod rules;
pub mod runtime_authority;
pub mod runtime_inventory_lease;
pub mod runtime_inventory_publication;
pub mod scheduled_routines;
pub mod settings_changes;
pub mod share_image_tool;
pub mod skill_content_watcher;
pub mod skill_inventory;
pub mod skills;
pub mod subagent_bot_runtime;
pub mod suggest_connection;
pub mod suggestion_budget;
pub mod system_prompt;
pub mod timezone;
pub mod tool_authority;
pub mod types;
pub mod wake_ups;
pub mod workspace_chats;

pub use bot_store::{BOT_STORE_FILE, BotStore, BotStoreError, BotStoreOptions};
pub use capability_key_store::{
    BOT_CAPABILITY_OPAQUE_KEY_BYTES, BOT_CAPABILITY_OPAQUE_KEY_FILENAME, BotCapabilityKeyError,
    BotCapabilityOpaqueKeyStore, BotCapabilityOpaqueKeyStoreOptions,
};
pub use capability_lease::{
    BotCapabilityAuthorityLease, BotCapabilityLeaseError, BotCapabilityLeaseIdentity, BotCapabilityLeaseRegistry,
    BotLeaseSignal, bot_capability_leases,
};
pub use capability_migration_seal::{
    BOT_CAPABILITY_MIGRATION_SEAL_FILE, BotCapabilityMigrationSeal, BotCapabilityMigrationSealOptions,
    BotCapabilitySealError,
};
pub use connection_dismissals::{
    BOT_CONNECTION_DISMISSALS_FILE, BotConnectionDismissalError, BotConnectionDismissalStore,
    BotConnectionDismissalStoreOptions,
};
pub use connection_setup::{ConnectionSetupWindow, ConnectionSetupWindows, FocusHistory, connection_setup_target};
pub use delivery::{
    BOT_DELIVERIES_FILE, BOT_DELIVERY_COUNTED_CLASSES, BotDeliveryClass, BotDeliveryDecision, BotDeliveryGateDeps,
    BotDeliveryGateInput, BotDeliveryRow, counted_today, decide_bot_delivery, delivery_visible_at, in_quiet_hours,
    local_day, quiet_hours_end, zoned_instant,
};
pub use health::{
    BotComputerCheck, BotHealthCheckDeps, BotHealthCheckId, BotHealthCheckResult, BotHealthCheckStatus,
    BotHealthReport, BotHealthStatus, BotHealthTrigger, BotRoutineFailure, BotRoutineFailureKind, DegradedConnection,
    ModelBindingCheck, ProviderAuthCheck, bot_health_status, model_binding_after_admission_failure,
    run_bot_health_checks,
};
pub use inbound_attachment::{
    BotInboundAttachmentHomeError, BotInboundAttachmentHomeLease, BotInboundAttachmentHomePorts,
    resolve_bot_inbound_attachment_home,
};
pub use managed_workspace::{BotManagedWorkspaceIncarnation, BotManagedWorkspaceResolution};
pub use memory::{BOT_MEMORY_BLOCKED_MESSAGE, MEMORY_SCAN_MAX_CHARS, MemoryScanResult, MemoryThreat, scan_memory_text};
pub use messages::framing::{bot_message_input_text, bot_reply_input_text};
pub use messages::roster::{
    BotRosterDeps, BotRosterEntry, BotRosterSpendingError, BotRosterUnavailable, project_bot_message_roster,
};
pub use mutation_gate::{BotMutationGate, bot_mutation_gate};
pub use pause_store::{
    BOT_PAUSES_FILE, BotPauseError, BotPauseOrigin, BotPauseRecord, BotPauseStore, BotPauseStoreOptions,
};
pub use system_prompt::{bot_wake_source_lines, escape_prompt_text};
pub use types::*;
