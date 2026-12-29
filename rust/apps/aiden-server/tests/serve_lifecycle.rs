//! Integration and unit parity tests for `aiden serve` startup and lifetime
//! (`packages/cli/tests/serve-startup.test.mjs` and `packages/cli/tests/serve-lifetime.test.mjs`).

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

#[path = "serve_lifecycle/e2e.rs"]
mod e2e;
#[path = "serve_daemon_turns/http_mcp.rs"]
mod http_mcp;
#[path = "serve_lifecycle/lifetime.rs"]
mod lifetime;
#[path = "serve_lifecycle/log_size.rs"]
mod log_size;
#[path = "serve_lifecycle/mcp_groups.rs"]
mod mcp_groups;
#[path = "serve_lifecycle/scheduled_watch.rs"]
mod scheduled_watch;
#[path = "serve_lifecycle/startup.rs"]
mod startup;
#[path = "serve_lifecycle/stopping.rs"]
mod stopping;
#[path = "serve_lifecycle/support.rs"]
mod support;
#[path = "serve_lifecycle/unsupported_provider.rs"]
mod unsupported_provider;

/// Subprocess entry point for `serve` invocations (`argv[1] == "serve"`). No-op under normal `cargo test`.
#[test]
fn serve() {
    support::maybe_run_daemon_harness();
}

/// Subprocess entry point for non-`serve` CLI invocations (`argv[1] != "serve"`). No-op under normal `cargo test`.
#[test]
fn cli_harness_entry() {
    support::maybe_run_daemon_harness();
}
