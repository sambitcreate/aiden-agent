//! `main/services/recent-chat-cache.ts`: a per-chat cache that keeps only the most recently
//! used chats. A miss only costs a recompute, so entries are always safe to drop.

/// `RecentChatCache<V>`.
#[derive(Debug)]
pub struct RecentChatCache<V> {
    max_entries: usize,
    /// Least recently used first.
    entries: Vec<(String, V)>,
}

impl<V> RecentChatCache<V> {
    /// A cache holding at most `max_entries` chats.
    pub fn new(max_entries: usize) -> Result<Self, String> {
        if max_entries < 1 {
            return Err("A recent-chat cache needs room for at least one chat.".to_owned());
        }
        Ok(Self { max_entries, entries: Vec::new() })
    }

    /// A cache with room for `max_entries` chats (the non-zero limit makes it infallible).
    pub fn with_limit(max_entries: std::num::NonZeroUsize) -> Self {
        Self { max_entries: max_entries.get(), entries: Vec::new() }
    }

    /// `size`.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the cache holds nothing.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Read an entry and mark its chat as the most recently used.
    pub fn get(&mut self, chat_id: &str) -> Option<&V> {
        let index = self.entries.iter().position(|(id, _)| id == chat_id)?;
        let entry = self.entries.remove(index);
        self.entries.push(entry);
        self.entries.last().map(|(_, value)| value)
    }

    /// Store an entry, dropping the least recently used chat beyond the limit.
    pub fn set(&mut self, chat_id: &str, value: V) {
        self.entries.retain(|(id, _)| id != chat_id);
        self.entries.push((chat_id.to_owned(), value));
        while self.entries.len() > self.max_entries {
            self.entries.remove(0);
        }
    }

    /// Forget a chat.
    pub fn delete(&mut self, chat_id: &str) {
        self.entries.retain(|(id, _)| id != chat_id);
    }
}
