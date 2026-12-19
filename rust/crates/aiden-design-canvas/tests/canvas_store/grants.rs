//! port-of: main/services/design-canvas/grants.test.ts

use aiden_design_canvas::canvas_store::{DesignGrant, DesignGrantRegistry};
use pretty_assertions::assert_eq;

/// ts: a grant is stable for the same chat and root and resolves back to both
#[test]
fn grant_is_stable_for_same_chat_and_root_and_resolves_back_to_both() {
    let grants = DesignGrantRegistry::new();
    let grant = grants.issue("chat-1", "/work/site");
    assert_eq!(grants.issue("chat-1", "/work/site"), grant);
    assert_eq!(
        grants.resolve(&grant),
        Some(DesignGrant { chat_id: "chat-1".to_owned(), workspace_root: "/work/site".to_owned() }),
    );
    assert_eq!(grant, grant.to_lowercase());
    assert_ne!(grants.issue("chat-2", "/work/site"), grant);
}

/// ts: a new root for the same chat issues a new grant and revokes the old one
#[test]
fn new_root_for_same_chat_issues_new_grant_and_revokes_old_one() {
    let grants = DesignGrantRegistry::new();
    let first = grants.issue("chat-1", "/work/a");
    let second = grants.issue("chat-1", "/work/b");
    assert_ne!(second, first);
    assert_eq!(grants.resolve(&first), None);
    assert_eq!(
        grants.resolve(&second),
        Some(DesignGrant { chat_id: "chat-1".to_owned(), workspace_root: "/work/b".to_owned() }),
    );
}

/// ts: revoking a chat, a root or everything makes its grants resolve to null
#[test]
fn revoking_chat_root_or_everything_makes_grants_resolve_to_null() {
    let grants = DesignGrantRegistry::new();
    let one = grants.issue("chat-1", "/work/a");
    let two = grants.issue("chat-2", "/work/a");
    let three = grants.issue("chat-3", "/work/b");
    grants.revoke_chat("chat-1");
    assert_eq!(grants.resolve(&one), None);
    assert_ne!(grants.resolve(&two), None);
    grants.revoke_root("/work/a/");
    assert_eq!(grants.resolve(&two), None);
    assert_ne!(grants.resolve(&three), None);
    grants.revoke_all();
    assert_eq!(grants.resolve(&three), None);
    assert_ne!(grants.issue("chat-1", "/work/a"), one);
}

/// ts: a chat holds a grant only for the root it was issued and until it is revoked
#[test]
fn chat_holds_grant_only_for_root_it_was_issued_and_until_revoked() {
    let grants = DesignGrantRegistry::new();
    grants.issue("chat-1", "/work/a");
    grants.issue("chat-2", "/work/b");
    assert!(grants.holds("chat-1", "/work/a"));
    assert!(!grants.holds("chat-1", "/work/b"), "another root is not covered");
    assert!(!grants.holds("chat-3", "/work/a"));
    grants.issue("chat-1", "/work/c");
    assert!(!grants.holds("chat-1", "/work/a"), "a new root replaces the old grant");
    grants.revoke_chat("chat-1");
    assert!(!grants.holds("chat-1", "/work/c"));
    grants.revoke_root("/work/b");
    assert!(!grants.holds("chat-2", "/work/b"));
}

/// ts: a guessed or malformed grant resolves to null
#[test]
fn guessed_or_malformed_grant_resolves_to_null() {
    let grants = DesignGrantRegistry::new();
    let real = grants.issue("chat-1", "/work/a");
    let too_long = format!("{real}x");
    let too_short = &real[1..];
    let upper = real.to_uppercase();
    let repeated = "a".repeat(52);
    for guess in [&repeated, &upper, &too_long, too_short, "", "__proto__", "constructor"] {
        assert_eq!(grants.resolve(guess), None, "unexpected resolution for {guess}");
    }
}
