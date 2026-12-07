//! port-of: main/services/chat-deletion-gate.test.ts

use aiden_chats::deletion::ChatDeletionGate;

/// ts: chat deletion closes admission until cross-store cleanup releases it
#[test]
fn chat_deletion_closes_admission_until_cross_store_cleanup_releases_it() {
    let gate = ChatDeletionGate::new();
    assert!(!gate.is_deleting("chat-1"));

    let release = gate.begin("chat-1").unwrap();
    assert!(gate.is_deleting("chat-1"));
    assert!(!gate.is_deleting("chat-2"));
    assert_eq!(gate.begin("chat-1").unwrap_err(), "This chat is already being deleted.");

    release.release();
    release.release();
    assert!(!gate.is_deleting("chat-1"));
}
