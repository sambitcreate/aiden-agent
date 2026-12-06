//! Ported Playwright specs (nextest `binary(e2e)`, `cargo xtask test --profile e2e`).
//!
//! Each module ports one `tests/e2e/*.spec.ts` file 1:1 over the in-process
//! [`aiden_e2e::AppHarness`]; cases the v0.1 app does not have yet are listed as excluded in
//! the desktop ledger shard with the milestone that owes them.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

mod accessibility;
mod agent_flows;
mod chat_follow_bottom;
mod chat_message_queue;
mod chat_shell_interactions;
mod cut_off_reply;
mod desktop_flows;
mod draft_agent_chats;
mod menu_and_window;
mod model_call_retry;
mod no_workspace_chat;
mod onboarding_lmstudio;
mod provider_failure_actions;
mod providers_settings;
mod settings_unification;
mod transcript_image_consent;
mod turn_admission;
mod usage_data;
