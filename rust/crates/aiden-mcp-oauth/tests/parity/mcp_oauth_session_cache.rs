//! port-of: main/services/mcp-oauth-session-cache.test.ts

use std::sync::Arc;

use aiden_mcp_oauth::session::McpOAuthSession;
use aiden_mcp_oauth::store::McpOAuthSessionCache;

use crate::support::{MemoryStore, tokens};

fn make_cache(store: &Arc<MemoryStore>) -> McpOAuthSessionCache {
    McpOAuthSessionCache::new(Arc::clone(store) as Arc<dyn aiden_mcp_oauth::store::McpOAuthSessionSource>)
}

/// ts: repeated token reads decrypt once until a write invalidates the cache
#[test]
fn repeated_token_reads_decrypt_once_until_a_write_invalidates_the_cache() {
    let store = Arc::new(MemoryStore::with_sessions(&[("figma", tokens("first"))]));
    let cache = make_cache(&store);
    for _ in 0..5 {
        assert_eq!(cache.get("figma").unwrap().tokens.unwrap().access_token, "first");
    }
    assert_eq!([store.reads(), store.decrypts()], [1, 1]);
    assert_eq!(cache.get("never-authorized").unwrap(), McpOAuthSession::default());
    assert_eq!(store.reads(), 1, "an absent entry is answered from the cached map");

    let mut copy = cache.get("figma").unwrap();
    copy.tokens.as_mut().unwrap().access_token = "mutated by caller".to_owned();
    assert_eq!(cache.get("figma").unwrap().tokens.unwrap().access_token, "first", "callers receive copies");

    store.write("figma", &tokens("rotated"));
    cache.invalidate();
    assert_eq!(cache.get("figma").unwrap().tokens.unwrap().access_token, "rotated");
    assert_eq!(store.reads(), 2);
}

/// ts: a read in flight across an invalidation never repopulates the cache with stale tokens
#[test]
fn a_read_in_flight_across_an_invalidation_never_repopulates_the_cache_with_stale_tokens() {
    let store = Arc::new(MemoryStore::with_sessions(&[("figma", tokens("before"))]));
    let cache = Arc::new(make_cache(&store));
    let release = store.hold_next_read();
    let reader = {
        let cache = Arc::clone(&cache);
        std::thread::spawn(move || cache.get("figma").unwrap().tokens.unwrap().access_token)
    };
    while store.reads() == 0 {
        std::thread::yield_now();
    }
    store.write("figma", &tokens("after"));
    cache.invalidate();
    drop(release);
    assert_eq!(reader.join().unwrap(), "before");
    assert_eq!(cache.get("figma").unwrap().tokens.unwrap().access_token, "after");
}

/// ts: unreadable storage is a distinct error from never authorized, and is not cached
#[test]
fn unreadable_storage_is_a_distinct_error_from_never_authorized_and_is_not_cached() {
    let store = Arc::new(MemoryStore::with_sessions(&[("figma", tokens("saved"))]));
    let cache = make_cache(&store);
    store.set_locked(true);
    let error = cache.get("figma").unwrap_err();
    assert!(error.is_storage_unavailable());
    assert!(error.message().contains("credential storage is unavailable"), "{}", error.message());
    assert_eq!(
        cache.get("other").unwrap(),
        McpOAuthSession::default(),
        "a server that never signed in is still just empty"
    );
    store.set_locked(false);
    assert_eq!(cache.get("figma").unwrap().tokens.unwrap().access_token, "saved");

    let unreadable = Arc::new(MemoryStore::default());
    unreadable.set_unreadable(true);
    let failing = make_cache(&unreadable);
    assert!(failing.get("figma").unwrap_err().is_storage_unavailable());
    unreadable.set_unreadable(false);
    assert_eq!(failing.get("figma").unwrap(), McpOAuthSession::default());
    assert_eq!(unreadable.reads(), 2, "a failed file read is retried");
}
