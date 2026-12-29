//! Rust-only: how many chats' pending deletions the store of helper runs takes.

use serde_json::json;

use crate::subagent_run_store_core::{MemoryState, controlled_store};

/// rust-only: `MAX_SUBAGENT_CHAT_TOMBSTONES` is 512 (main/services/subagents/subagent-run-store-core.ts:28)
#[tokio::test]
async fn a_file_with_as_many_pending_chat_deletions_as_electron_writes_is_read() {
    let deletions = |count: usize| (0..count).map(|n| format!("chat-{n}")).collect::<Vec<_>>();
    let contents = |count| json!({ "version": 1, "runs": [], "pendingChatDeletions": deletions(count) }).to_string();
    for count in [300, 512] {
        let store = controlled_store(MemoryState::from_str(&contents(count)));
        store.initialize().await.unwrap();
        assert_eq!(store.pending_chat_deletions().await.unwrap().len(), count);
    }
    assert!(controlled_store(MemoryState::from_str(&contents(513))).initialize().await.is_err());
}
