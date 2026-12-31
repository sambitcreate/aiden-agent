//! port-of: main/services/mcp-oauth-operation.test.ts

use std::sync::Arc;

use aiden_mcp_oauth::operation::{McpOAuthOperationGate, SUSPENDED};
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

/// ts: concurrent interactive authorizations for the same server are tracked together and claimCommit settles siblings
/// Main #1148: concurrent sign-ins for one server run together until one of them claims the commit.
#[test]
fn claiming_the_commit_settles_the_other_sign_ins_of_the_server() {
    let gate = McpOAuthOperationGate::new();
    let background = gate.snapshot("linear");
    let first = gate.begin("linear").unwrap();
    let second = gate.begin("linear").unwrap();
    assert!(gate.is_current_operation(&first) && gate.is_current_operation(&second));
    assert!(!gate.is_current(&background));

    assert!(gate.claim_commit(&second));
    assert!(gate.is_current_operation(&second));
    assert_eq!(first.signal.reason(), Some(AbortReason::CompletedElsewhere));
    assert!(!gate.is_current_operation(&first));
    assert!(!gate.claim_commit(&first));
    assert!(gate.assert_mutation_allowed_operation("linear", &first).unwrap_err().contains("in progress"));

    // The settled sign-in's own cleanup must not end the committing one.
    gate.end(&first);
    assert!(gate.is_current_operation(&second));
    gate.end(&second);
    assert!(gate.is_current(&gate.snapshot("linear")));
}

/// ts: cleanup invalidates every concurrent attempt without letting their end clear a newer flow
#[test]
fn cleanup_invalidates_the_old_generation_without_letting_its_end_clear_a_newer_flow() {
    let gate = McpOAuthOperationGate::new();
    let old = gate.begin("linear").unwrap();
    let sibling = gate.begin("linear").unwrap();
    gate.invalidate("linear");
    for ended in [&old, &sibling] {
        assert_eq!(ended.signal.is_aborted(), true);
        assert_eq!(gate.is_current_operation(ended), false);
    }
    assert!(gate.assert_mutation_allowed_operation("linear", &old).unwrap_err().contains("in progress"));

    let current = gate.begin("linear").unwrap();
    gate.end(&old);
    gate.end(&sibling);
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

/// ts: cancelling a waiting sign-in aborts every active attempt as cancelled and lets new sign-ins start at once
#[test]
fn cancelling_a_waiting_sign_in_aborts_it_as_cancelled_and_lets_a_new_sign_in_start_at_once() {
    let gate = McpOAuthOperationGate::new();
    assert_eq!(gate.cancel("linear"), false);
    let waiting = gate.begin("linear").unwrap();
    let sibling = gate.begin("linear").unwrap();
    assert_eq!(gate.cancel("linear"), true);
    for ended in [&waiting, &sibling] {
        assert_eq!(ended.signal.reason(), Some(AbortReason::Cancelled));
        assert_eq!(gate.is_current_operation(ended), false);
    }
    // The cancelled flows' own cleanup must not end their replacements.
    let retry = gate.begin("linear").unwrap();
    let second_retry = gate.begin("linear").unwrap();
    gate.end(&waiting);
    gate.end(&sibling);
    assert_eq!(gate.is_current_operation(&retry), true);
    gate.end(&retry);
    assert_eq!(gate.is_current_operation(&second_retry), true);
}
