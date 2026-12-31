//! The pure TypeScript modules that more than one package imports (master plan D21, 9.1).
//!
//! Each module ports one `renderer/shared/*` or `main/shared/*` file (or the named functions of
//! one) whose callers live in several crates, so no feature crate has to depend on another to
//! reach it. The full scan and the list of deferred functions are in `rust/ARCHITECTURE.md`
//! ("Shared layer").

#![forbid(unsafe_code)]

pub mod agent_command_environment;
pub mod app_controls;
pub mod app_destinations;
pub mod assistant_turn_stats;
pub mod attachment_contract;
pub mod bot_computer_target;
pub mod bot_routine_thinking;
pub mod bots;
pub mod browser_element_grab;
pub mod built_in_skills;
pub mod chat_activity;
pub mod chat_row_state;
pub mod child_chats;
pub mod command_output;
pub mod command_reading;
mod credential;
pub mod credential_names;
pub mod credential_text;
pub mod deep_link;
pub mod edit_hunks;
pub mod follow_through;
pub mod gemini_usage_scope;
pub mod generation_thinking;
pub mod google_provider;
pub mod js;
pub mod mcp_apps;
pub mod model_visibility;
pub mod notification_preview;
pub mod pdf_names;
pub mod private_wire_keys;
pub mod provider_failure;
pub mod redaction;
pub mod relative_time;
pub mod search_fold;
pub mod silent_reply;
pub mod skill_provenance;
pub mod stderr_diagnostics;
pub mod text_match;
pub mod tool_approval_preview;
pub mod tool_approval_scope;
pub mod turn_checkpoints;
pub mod window_chrome;
pub mod workspace_name;
