//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

mod acp_generation_host_feed;
mod chat_first_message_commit;
mod chat_preferences;
mod chat_transition;
mod desktop_cli_core;
mod environment_subagents_contract;
mod floating_chat_app;
mod git_branch_picker_draft;
mod main_window_options;
mod native_ipc_core;
mod shortcut_registration_core;
mod shortcut_transaction_core;
mod transcript_images;
