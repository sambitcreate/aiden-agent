//! port-of: main/services/mcp-oauth-store-core.test.ts

use std::cell::Cell;

use aiden_mcp_oauth::store::{CREDENTIALS_CHANGED, McpOAuthStoreError, commit_owned_mutation};

/// ts: an OAuth mutation whose owner is already stale never publishes
#[test]
fn an_oauth_mutation_whose_owner_is_already_stale_never_publishes() {
    let published = Cell::new(false);
    let error = commit_owned_mutation(
        || false,
        || {
            published.set(true);
            Ok(())
        },
        || Ok(()),
    )
    .unwrap_err();
    assert!(error.message().contains("changed while this operation"), "{}", error);
    assert_eq!(published.get(), false);
}

/// ts: an OAuth owner invalidated during publication rolls the durable state back
#[test]
fn an_oauth_owner_invalidated_during_publication_rolls_the_durable_state_back() {
    let current = Cell::new(true);
    let events = std::cell::RefCell::new(Vec::new());
    let error = commit_owned_mutation(
        || current.get(),
        || {
            events.borrow_mut().push("publish");
            current.set(false);
            Ok(())
        },
        || {
            events.borrow_mut().push("rollback");
            Ok(())
        },
    )
    .unwrap_err();
    assert!(error.message().contains("changed while this operation"), "{}", error);
    assert_eq!(*events.borrow(), ["publish", "rollback"]);
}

/// ts: a current OAuth owner commits without rollback
#[test]
fn a_current_oauth_owner_commits_without_rollback() {
    let events = std::cell::RefCell::new(Vec::new());
    commit_owned_mutation(
        || true,
        || {
            events.borrow_mut().push("publish");
            Ok(())
        },
        || {
            events.borrow_mut().push("rollback");
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(*events.borrow(), ["publish"]);
}

/// ts: a partially failed OAuth publication restores its predecessor
#[test]
fn a_partially_failed_oauth_publication_restores_its_predecessor() {
    let events = std::cell::RefCell::new(Vec::new());
    let result = commit_owned_mutation(
        || true,
        || {
            events.borrow_mut().push("publish");
            Err(McpOAuthStoreError::plain("directory sync failed"))
        },
        || {
            events.borrow_mut().push("rollback");
            Ok(())
        },
    );
    assert_eq!(result.unwrap_err().message(), "directory sync failed");
    assert_eq!(*events.borrow(), ["publish", "rollback"]);
    // The fence's own message is what a superseded owner reports.
    assert!(CREDENTIALS_CHANGED.contains("changed while this operation"));
}
