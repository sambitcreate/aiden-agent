//! Integration tests porting `packages/cli/tests/parity.test.mjs` (all 120 TS test titles / 121 runtime cases).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::disallowed_methods,
    reason = "integration tests assert loudly and use real temp paths/timing"
)]

mod serve_parity {
    pub mod bot {
        pub mod access;
        pub mod access_files;
        pub mod connections;
        pub mod cut_short;
        pub mod electron_files;
        pub mod erase;
        pub mod held_elsewhere;
        pub mod hooks;
        pub mod limits;
        pub mod long_chats;
        pub mod messages;
        pub mod old_chats;
        pub mod outside_words;
        pub mod phone {
            pub mod errors;
            pub mod refusals;
            pub mod sessions;
        }
        pub mod phones;
        pub mod planning;
        pub mod queue;
        pub mod routine_hooks;
        pub mod routine_turns;
        pub mod routines;
        pub mod setup;
        pub mod shared_store;
        pub mod tools;
    }
    pub mod bots_and_subagents;
    pub mod cli_admin_and_credentials;
    pub mod cli_data_safety;
    mod connector_app_tools;
    pub mod daemon_hooks_and_remote;
    mod entra_sign_in;
    pub mod file_look_ups;
    pub mod generation_watchdog_sleep;
    pub mod mcp_and_oauth;
    pub mod mcp_secret_masking;
    pub mod preset_refusals;
    pub mod remote_restart;
    pub mod scheduled_checks;
    pub mod schedules_and_watchdog;
    pub mod session_transfer;
    pub mod sessions_usage_and_cache;
    pub mod speech_command;
    pub mod stored_sign_in;
    pub mod stores_and_lifecycle;
    pub mod support;
}
