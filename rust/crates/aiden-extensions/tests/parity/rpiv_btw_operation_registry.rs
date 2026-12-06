//! port-of: main/services/rpiv-btw/operation-registry.test.ts

use aiden_agent_core::CancelSignal;
use aiden_extensions::rpiv_btw::BtwOperationRegistry;

/// ts: BTW registry enforces per-chat/global admission and owner-fenced cancellation
#[tokio::test]
async fn btw_registry_enforces_per_chat_global_admission_and_owner_fenced_cancellation() {
    let registry = BtwOperationRegistry::new(2);
    let first = CancelSignal::new();
    let second = CancelSignal::new();
    let release_first = registry.reserve("chat-a", "request-a", "document-a", first.clone()).expect("first slot");
    let release_second = registry.reserve("chat-b", "request-b", "document-b", second.clone()).expect("second slot");

    assert!(registry.reserve("chat-a", "other", "document-a", CancelSignal::new()).is_none());
    assert!(registry.reserve("chat-c", "request-c", "document-c", CancelSignal::new()).is_none());
    assert!(!registry.cancel("chat-a", Some("request-a"), Some("wrong-document")));
    assert!(!first.is_cancelled());
    assert!(registry.cancel("chat-a", Some("request-a"), Some("document-a")));
    assert!(first.is_cancelled());

    release_first.release();
    let third =
        registry.reserve("chat-c", "request-c", "document-c", CancelSignal::new()).expect("third slot after release");
    release_second.release();
    third.release();
}

/// ts: foreground transition aborts only the matching side request
#[test]
fn foreground_transition_aborts_only_the_matching_side_request() {
    let registry = BtwOperationRegistry::new(2);
    let first = CancelSignal::new();
    let second = CancelSignal::new();
    let release_first = registry.reserve("chat-a", "request-a", "document-a", first.clone()).unwrap();
    let release_second = registry.reserve("chat-b", "request-b", "document-b", second.clone()).unwrap();

    assert!(registry.abort_for_foreground("chat-a"));
    assert!(first.is_cancelled());
    assert!(!second.is_cancelled());
    release_first.release();
    release_second.release();
}

/// ts: chat deletion detaches a provider that ignores abort after a bounded grace
#[tokio::test]
async fn chat_deletion_detaches_a_provider_that_ignores_abort_after_a_bounded_grace() {
    let registry = BtwOperationRegistry::new(1);
    let signal = CancelSignal::new();
    let release_late = registry.reserve("chat-a", "request-a", "document-a", signal.clone()).unwrap();

    assert!(!registry.cancel_and_settle("chat-a", 5).await);
    assert!(signal.is_cancelled());
    assert!(!registry.has("chat-a"));
    assert!(!registry.is_current("chat-a", "request-a"));

    let next = CancelSignal::new();
    let release_next = registry.reserve("chat-a", "request-b", "document-b", next).expect("slot freed after grace");
    release_late.release();
    assert!(registry.is_current("chat-a", "request-b"));
    release_next.release();
}
