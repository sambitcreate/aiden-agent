//! `renderer/lib/chat-deletion-cache.ts`: exact chat tombstones for the renderer's lifetime so a
//! late terminal delivery cannot reinstall a chat the person deleted.
//!
//! The Rune app keeps its chat view in one store instead of React Query, so the cache surface is
//! a small trait: a host cancels an in-flight read and drops the chat's cached view, while this
//! module owns the tombstone set every surface checks before reinstalling a chat.

use std::collections::HashSet;
use std::sync::Mutex;

/// The per-chat renderer caches a successful deletion drops.
pub trait ChatCache {
    /// Cancel an in-flight read of this chat, so its completion cannot reinstall it.
    fn cancel_chat_read(&self, chat_id: &str);
    /// Drop the cached transcript.
    fn remove_chat(&self, chat_id: &str);
    /// Drop the chat's queue, composer draft, pointed-at elements and design results.
    fn discard_chat_state(&self, chat_id: &str);
}

/// `deletedChatIds`: chat ids are never reused, so the tombstones last for the renderer's life.
#[derive(Debug, Default)]
pub struct DeletedChats {
    ids: Mutex<HashSet<String>>,
}

impl DeletedChats {
    /// An empty tombstone set.
    pub fn new() -> Self {
        Self::default()
    }

    /// `isChatCacheDeleted(chatId)`.
    pub fn is_deleted(&self, chat_id: &str) -> bool {
        self.ids.lock().map(|ids| ids.contains(chat_id)).unwrap_or(true)
    }

    /// `removeDeletedChatFromCache(cache, chatId)`.
    pub fn remove_deleted_chat_from_cache(&self, cache: &dyn ChatCache, chat_id: &str) {
        if let Ok(mut ids) = self.ids.lock() {
            ids.insert(chat_id.to_owned());
        }
        cache.discard_chat_state(chat_id);
        cache.cancel_chat_read(chat_id);
        cache.remove_chat(chat_id);
    }
}
