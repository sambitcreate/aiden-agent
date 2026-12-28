//! Which writes of a connector's sign-in end the Bot work that was checked against it
//! (`fenceBotAuthority` in `main/services/mcp-oauth-store.ts`).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_mcp_oauth::grant_fence::GrantFencedStore;
use aiden_mcp_oauth::session::McpOAuthSession;
use aiden_mcp_oauth::store::McpOAuthSessionStore;

use crate::support::{MemoryStore, tokens};

/// rust-only: a changed grant is told before and after its write, a renewed token and an empty removal are not
#[test]
fn only_a_changed_grant_is_told_on_both_sides_of_its_write() {
    let told = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&told);
    let inner = Arc::new(MemoryStore::with_sessions(&[("figma", tokens("first"))]));
    let changed = Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    });
    let store = GrantFencedStore::new(inner, changed);
    let current = || true;
    let since = || told.swap(0, Ordering::SeqCst);

    store.set("figma", &tokens("renewed"), &current).unwrap();
    assert_eq!(since(), 0, "a renewed token is the same sign-in");
    store.update("figma", &mut |_| Some(tokens("again")), &current).unwrap();
    assert_eq!(since(), 0);
    store.update("figma", &mut |_| None, &current).unwrap();
    assert_eq!(since(), 0, "nothing was written");
    store.clear("linear", &current).unwrap();
    assert_eq!(since(), 0, "there was no sign-in");

    store.set("linear", &tokens("new"), &current).unwrap();
    assert_eq!(since(), 2, "a new sign-in");
    store.update("linear", &mut |_| Some(McpOAuthSession::default()), &current).unwrap();
    assert_eq!(since(), 2, "its tokens are gone");
    store.clear("figma", &current).unwrap();
    assert_eq!(since(), 2, "signed out");
    store.clear_all(&current).unwrap();
    assert_eq!(since(), 2);
}
