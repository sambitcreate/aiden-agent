//! Everyday v0.2 runtime extensions and turn tool policies (`docs/plans/rust-rune-port/agent.md`):
//! - `chat_turn_tool_policy` (`main/services/chat-turn-tool-policy.ts`)
//! - `ask_user_question` (`main/services/ask-user-question-{coordinator,extension}.ts`)
//! - `rpiv_todo` (`main/services/rpiv-todo/*`)
//! - `rpiv_btw` (`main/services/rpiv-btw/*`, `renderer/shared/btw.ts`)
//! - `advisor` (`main/services/advisor-*.ts`, `renderer/shared/advisor.ts`)
//! - `display_image` (`main/services/display-image-extension.ts`)
//! - `agents_instructions` (`main/services/agents-instructions.ts`, `renderer/shared/agents-instructions-notice.ts`)
//!
//! Tier 3 headless crate.

#![forbid(unsafe_code)]

pub mod advisor;
pub mod advisor_shared;
pub mod agents_instructions;
pub mod agents_instructions_notice;
pub mod ask_user_question;
pub mod btw_shared;
pub mod chat_turn_tool_policy;
pub mod display_image;
pub mod generative_ui;
pub mod mcp_apps_policy;
pub mod model_image_references;
pub mod model_tools;
pub mod preview_visual;
pub mod rpiv_btw;
pub mod rpiv_todo;
