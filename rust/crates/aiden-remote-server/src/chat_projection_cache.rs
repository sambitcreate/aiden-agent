//! Bounded LRU cache for projected Remote chats (`main/services/aiden-remote-chats.ts`,
//! origin/main `#1100`).
//!
//! Keys token-bearing chats in O(1) by `summaryRevision` + header fields + message count +
//! last message identity/timestamp (falling back to a full SHA-256 content fingerprint for
//! legacy chats without a valid `rev_` token), scoped by projection flags/capabilities so two
//! capability/flag sets never share a projected result. Also allows `require_revision` to reuse
//! a matched cache entry's revision without populating the cache on a miss.

use std::sync::{Mutex, PoisonError};

use aiden_chats::is_chat_summary_revision;
use aiden_json::{Object, Value};
use aiden_remote_host::HostResult;
use aiden_remote_host::chats::{chat_revision, project_chat_with};
use sha2::{Digest as _, Sha256};

/// Maximum cached chats per `ChatService` instance (matches TS `CHAT_CACHE_MAX_ENTRIES = 64`).
pub const CHAT_PROJECTION_CACHE_MAX_ENTRIES: usize = 64;
/// Maximum estimated UTF-8 bytes held across all cached projections (8 MiB).
pub const CHAT_PROJECTION_CACHE_MAX_BYTES: usize = 8 * 1024 * 1024;

/// O(1) cache key for a token-bearing chat, or full content SHA-256 fingerprint for legacy chats.
pub fn chat_cache_key(chat: &Object, scope_flags: u8) -> String {
    if let Some(rev) = chat.get("summaryRevision").and_then(Value::as_str)
        && is_chat_summary_revision(rev)
    {
        let messages = chat.get("messages").and_then(Value::as_array);
        let msg_len = messages.map_or(0, Vec::len);
        let last = messages.and_then(|list| list.last()).and_then(Value::as_object);
        let key_val = aiden_json::json!([
            scope_flags as f64,
            rev,
            chat.get("id").cloned().unwrap_or(Value::Null),
            chat.get("workspaceId").cloned().unwrap_or(Value::Null),
            chat.get("botId").cloned().unwrap_or(Value::Null),
            chat.get("title").cloned().unwrap_or(Value::Null),
            chat.get("providerId").cloned().unwrap_or(Value::Null),
            chat.get("model").cloned().unwrap_or(Value::Null),
            chat.get("thinkingLevel").cloned().unwrap_or(Value::Null),
            chat.get("createdAt").cloned().unwrap_or(Value::Null),
            chat.get("updatedAt").cloned().unwrap_or(Value::Null),
            chat.get("forkedFrom").cloned().unwrap_or(Value::Null),
            msg_len as f64,
            last.and_then(|m| m.get("id")).cloned().unwrap_or(Value::Null),
            last.and_then(|m| m.get("createdAt")).cloned().unwrap_or(Value::Null),
        ]);
        return format!("rev:{}", aiden_json::to_string(&key_val));
    }
    let mut hasher = Sha256::new();
    hasher.update([scope_flags]);
    hasher.update(aiden_json::to_string(&Value::Object(chat.clone())).as_bytes());
    let digest: [u8; 32] = hasher.finalize().into();
    format!("fp:{}", base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, digest))
}

#[derive(Clone)]
struct CachedProjection {
    cache_key: String,
    revision: String,
    projected: Value,
    approx_bytes: usize,
}

struct CacheInner {
    /// Bounded LRU list (oldest at front, newest at back; max 64 entries).
    entries: Vec<((String, u8), CachedProjection)>,
    total_bytes: usize,
    hits: usize,
    misses: usize,
}

/// Bounded LRU cache for projected Remote chats and their revisions.
pub struct ChatProjectionCache {
    max_entries: usize,
    max_bytes: usize,
    inner: Mutex<CacheInner>,
}

impl Default for ChatProjectionCache {
    fn default() -> Self {
        Self::new(CHAT_PROJECTION_CACHE_MAX_ENTRIES, CHAT_PROJECTION_CACHE_MAX_BYTES)
    }
}

impl ChatProjectionCache {
    pub fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            max_bytes: max_bytes.max(1024),
            inner: Mutex::new(CacheInner { entries: Vec::new(), total_bytes: 0, hits: 0, misses: 0 }),
        }
    }

    /// Returns a cached projection for `(chat_id, scope_flags)` or projects and caches it.
    pub fn project_chat(&self, chat: &Object, title_pending: bool) -> HostResult<Value> {
        let scope_flags = u8::from(title_pending);
        let Some(chat_id) = chat.get("id").and_then(Value::as_str) else {
            return project_chat_with(chat, title_pending);
        };
        let cache_key = chat_cache_key(chat, scope_flags);
        let map_key = (chat_id.to_owned(), scope_flags);

        {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(idx) = inner.entries.iter().position(|(k, _)| *k == map_key)
                && inner.entries[idx].1.cache_key == cache_key
            {
                let item = inner.entries.remove(idx);
                let projected = item.1.projected.clone();
                inner.entries.push(item);
                inner.hits += 1;
                return Ok(projected);
            }
            inner.misses += 1;
        }

        let projected = project_chat_with(chat, title_pending)?;
        let revision =
            projected.get("revision").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| chat_revision(chat));
        let approx_bytes = aiden_json::to_string(&projected).len();

        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(idx) = inner.entries.iter().position(|(k, _)| *k == map_key) {
            let (_, old) = inner.entries.remove(idx);
            inner.total_bytes = inner.total_bytes.saturating_sub(old.approx_bytes);
        }
        if approx_bytes <= self.max_bytes {
            while inner.entries.len() >= self.max_entries
                || inner.total_bytes.saturating_add(approx_bytes) > self.max_bytes
            {
                if inner.entries.is_empty() {
                    break;
                }
                let (_, evicted) = inner.entries.remove(0);
                inner.total_bytes = inner.total_bytes.saturating_sub(evicted.approx_bytes);
            }
            inner.total_bytes = inner.total_bytes.saturating_add(approx_bytes);
            inner
                .entries
                .push((map_key, CachedProjection { cache_key, revision, projected: projected.clone(), approx_bytes }));
        }
        Ok(projected)
    }

    /// Reuses a matched cached projection's `revision` in O(1); on a miss computes
    /// `chat_revision(chat)` directly without populating the projection cache.
    pub fn current_revision(&self, chat: &Object, title_pending: bool) -> String {
        let scope_flags = u8::from(title_pending);
        if let Some(chat_id) = chat.get("id").and_then(Value::as_str) {
            let cache_key = chat_cache_key(chat, scope_flags);
            let map_key = (chat_id.to_owned(), scope_flags);
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(idx) = inner.entries.iter().position(|(k, _)| *k == map_key)
                && inner.entries[idx].1.cache_key == cache_key
            {
                let item = inner.entries.remove(idx);
                let revision = item.1.revision.clone();
                inner.entries.push(item);
                inner.hits += 1;
                return revision;
            }
        }
        chat_revision(chat)
    }

    /// Evicts all scope variants for `chat_id` (called on mutations and deletions).
    pub fn evict(&self, chat_id: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let mut removed_bytes = 0usize;
        inner.entries.retain(|((id, _), entry)| {
            if id == chat_id {
                removed_bytes = removed_bytes.saturating_add(entry.approx_bytes);
                false
            } else {
                true
            }
        });
        inner.total_bytes = inner.total_bytes.saturating_sub(removed_bytes);
    }

    /// Returns `(hits, misses, entry_count)` for tests and telemetry.
    pub fn stats(&self) -> (usize, usize, usize) {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        (inner.hits, inner.misses, inner.entries.len())
    }
}
