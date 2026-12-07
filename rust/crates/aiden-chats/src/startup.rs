//! `main/services/startup-chat-reconciliation.ts`: startup garbage collection for chat-scoped
//! state. It must read the full, unfiltered index: feature-owned chats are hidden from listings,
//! not deleted, and their effect and compaction state has to survive a restart.

use std::collections::BTreeSet;

use aiden_json::{Object, Value};

use crate::store::{ChatStore, ChatStoreError};

/// `ChatScopedStore`: a store whose rows are keyed by chat id.
pub trait ChatScopedStore {
    /// Drop state for chats outside `valid_chat_ids`.
    fn reconcile_chats(&self, valid_chat_ids: &BTreeSet<String>) -> Result<(), String>;
}

/// `reconcileChatScopedStores(chatStore, stores)`: the full set of chat ids that still exist,
/// after every store has pruned its own state.
pub fn reconcile_chat_scoped_stores(
    chat_store: &ChatStore,
    stores: &[&dyn ChatScopedStore],
) -> Result<BTreeSet<String>, ChatStoreError> {
    let chat_ids: BTreeSet<String> = chat_store
        .list(None)?
        .iter()
        .filter_map(|chat: &Object| chat.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect();
    for store in stores {
        store.reconcile_chats(&chat_ids).map_err(ChatStoreError::Refused)?;
    }
    Ok(chat_ids)
}
