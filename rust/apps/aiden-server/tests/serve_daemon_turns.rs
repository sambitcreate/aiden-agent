//! Parity test suite for `aiden serve` daemon turns, CLI runtime, and extensions
//! (`packages/cli/tests/daemon-turns.test.mjs`, `packages/cli/tests/runtime.test.mjs`,
//! `packages/cli/tests/extensions.test.mjs`).

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test fixtures panic on malformed setup")]

mod serve_daemon_turns {
    pub mod advisor;
    pub mod bot_chat_hooks;
    pub mod bot_fixtures;
    pub mod cloud_providers;
    pub mod compaction;
    pub mod connector_changes;
    pub mod connector_sign_ins;
    pub mod daemon_turns_core;
    pub mod daemon_turns_hooks_cache;
    pub mod daemon_turns_security;
    pub mod extensions;
    pub mod http_mcp;
    pub mod memory_approvals;
    pub mod npm_chats;
    pub mod on_demand_tools;
    pub mod own_system_prompt;
    pub mod own_tools;
    pub mod provider_billing;
    pub mod provider_requests;
    pub mod recovery;
    pub mod run_command;
    pub mod runtime;
    pub mod spilled_output;
    pub mod stored_key_masking;
    pub mod support;
    pub mod turn_content;
    pub mod turn_features;
}

/// Real OS-process entry point invoked by the subprocess wrapper in `tests/serve_daemon_turns/runtime.rs`
/// so CLI runtime, SIGHUP, `--daemon`/`serve stop`, EPIPE, and deleted-cwd tests execute in real
/// child processes against `serve_startup` and `daemon_turns`.
#[test]
fn serve_daemon_turns_cli_harness_entry() {
    let env = aiden_core::EnvSnapshot::capture_all();
    if env.get("AIDEN_DAEMON_TURNS_CLI_MODE") != Some("cli") {
        return;
    }
    let raw = env.get("AIDEN_DAEMON_TURNS_CLI_ARGS").unwrap_or_default();
    let args: Vec<String> = if raw.is_empty() { Vec::new() } else { raw.split('\x1f').map(str::to_owned).collect() };
    let code = serve_daemon_turns::support::run_cli_harness_process(&args);
    std::process::exit(code);
}
