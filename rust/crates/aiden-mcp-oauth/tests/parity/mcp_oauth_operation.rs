//! port-of: main/services/mcp-oauth-operation.test.ts

use std::sync::Arc;

use aiden_mcp_oauth::operation::{ALREADY_IN_PROGRESS, McpOAuthOperationGate, SUSPENDED};
use aiden_mcp_oauth::signal::AbortReason;

/// ts: background OAuth cannot mutate PKCE while interactive authorization owns the server
#[test]
fn background_oauth_cannot_mutate_pkce_while_interactive_authorization_owns_the_server() {
    let gate = McpOAuthOperationGate::new();
    let background = gate.snapshot("linear");
    let operation = gate.begin("linear").unwrap();
    assert!(gate.assert_mutation_allowed("linear", &background).unwrap_err().contains("in progress"));
    gate.assert_mutation_allowed_operation("linear", &operation).unwrap();
    gate.assert_mutation_allowed("notion", &gate.snapshot("notion")).unwrap();
    gate.end(&operation);
    gate.assert_mutation_allowed("linear", &gate.snapshot("linear")).unwrap();
}

/// ts: duplicate interactive authorization is rejected
#[test]
fn duplicate_interactive_authorization_is_rejected() {
    let gate = McpOAuthOperationGate::new();
    gate.begin("linear").unwrap();
    assert!(gate.begin("linear").unwrap_err().contains("already in progress"));
}

/// ts: cleanup invalidates the old generation without letting its end clear a newer flow
#[test]
fn cleanup_invalidates_the_old_generation_without_letting_its_end_clear_a_newer_flow() {
    let gate = McpOAuthOperationGate::new();
    let old = gate.begin("linear").unwrap();
    gate.invalidate("linear");
    assert_eq!(old.signal.is_aborted(), true);
    assert_eq!(gate.is_current_operation(&old), false);
    assert!(gate.assert_mutation_allowed_operation("linear", &old).unwrap_err().contains("in progress"));

    let current = gate.begin("linear").unwrap();
    gate.end(&old);
    assert_eq!(gate.is_current_operation(&current), true);
    gate.end(&current);
}

/// ts: cleanup permanently invalidates a background refresh generation
#[test]
fn cleanup_permanently_invalidates_a_background_refresh_generation() {
    let gate = McpOAuthOperationGate::new();
    let background = gate.snapshot("linear");
    gate.assert_mutation_allowed("linear", &background).unwrap();
    gate.invalidate("linear");
    assert!(gate.assert_mutation_allowed("linear", &background).unwrap_err().contains("in progress"));
    gate.assert_mutation_allowed("linear", &gate.snapshot("linear")).unwrap();
}

/// ts: cleanup suspension blocks new OAuth operations and every stale writer until release
#[test]
fn cleanup_suspension_blocks_new_oauth_operations_and_every_stale_writer_until_release() {
    let gate = Arc::new(McpOAuthOperationGate::new());
    let background = gate.snapshot("linear");
    let release = gate.suspend("linear");
    assert!(gate.begin("linear").unwrap_err().contains("being updated"));
    assert!(SUSPENDED.contains("being updated"));
    assert!(gate.assert_mutation_allowed("linear", &background).unwrap_err().contains("in progress"));
    let during_cleanup = gate.snapshot("linear");
    assert_eq!(gate.is_current(&during_cleanup), false);
    release.release();
    assert_eq!(gate.is_current(&during_cleanup), false);
    let next = gate.begin("linear").unwrap();
    assert_eq!(gate.is_current_operation(&next), true);
}

/// ts: cancelling a waiting sign-in aborts it as cancelled and lets a new sign-in start at once
#[test]
fn cancelling_a_waiting_sign_in_aborts_it_as_cancelled_and_lets_a_new_sign_in_start_at_once() {
    let gate = McpOAuthOperationGate::new();
    assert_eq!(gate.cancel("linear"), false);
    let waiting = gate.begin("linear").unwrap();
    assert_eq!(gate.cancel("linear"), true);
    assert_eq!(waiting.signal.is_aborted(), true);
    assert_eq!(waiting.signal.reason(), Some(AbortReason::Cancelled));
    assert_eq!(gate.is_current_operation(&waiting), false);
    // The cancelled flow's own cleanup must not end its replacement.
    let retry = gate.begin("linear").unwrap();
    gate.end(&waiting);
    assert_eq!(gate.is_current_operation(&retry), true);
    assert!(gate.begin("linear").unwrap_err().contains("already in progress"));
    assert_eq!(ALREADY_IN_PROGRESS, "Authorization is already in progress for this MCP server.");
}
