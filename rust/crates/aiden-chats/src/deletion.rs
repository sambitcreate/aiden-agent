//! `main/services/chat-deletion-gate.ts`: closes chat-generation admission while a chat and
//! its private inspector history are deleted together. Callers begin before their first
//! awaited delete and release only after both stores have settled.

use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// `ChatDeletionGate`.
#[derive(Debug, Default)]
pub struct ChatDeletionGate {
    deleting: Mutex<HashSet<String>>,
}

/// `begin`'s release callback. Calling it more than once is a no-op.
#[derive(Debug)]
pub struct ChatDeletionRelease<'a> {
    gate: &'a ChatDeletionGate,
    chat_id: String,
    released: AtomicBool,
}

impl ChatDeletionRelease<'_> {
    /// Release the chat. Idempotent, as the TS callback is.
    pub fn release(&self) {
        if self.released.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Ok(mut deleting) = self.gate.deleting.lock() {
            deleting.remove(&self.chat_id);
        }
    }
}

/// A deletion begun through an `Arc` gate whose release owns it, so a `'static` release can hold
/// the fence (the chat application service's `beginChatDeletion`).
#[derive(Debug)]
pub struct OwnedChatDeletionRelease {
    gate: std::sync::Arc<ChatDeletionGate>,
    chat_id: String,
    released: AtomicBool,
}

impl OwnedChatDeletionRelease {
    /// Release the chat. Idempotent, as the borrowed release is.
    pub fn release(&self) {
        if self.released.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Ok(mut deleting) = self.gate.deleting.lock() {
            deleting.remove(&self.chat_id);
        }
    }
}

impl ChatDeletionGate {
    /// An empty gate.
    pub fn new() -> Self {
        Self::default()
    }

    /// [`Self::begin`] whose release owns the gate.
    pub fn begin_owned(self: &std::sync::Arc<Self>, chat_id: &str) -> Result<OwnedChatDeletionRelease, String> {
        let mut deleting = self.deleting.lock().map_err(|_| "The chat deletion gate is unavailable.".to_owned())?;
        if !deleting.insert(chat_id.to_owned()) {
            return Err("This chat is already being deleted.".to_owned());
        }
        Ok(OwnedChatDeletionRelease {
            gate: std::sync::Arc::clone(self),
            chat_id: chat_id.to_owned(),
            released: AtomicBool::new(false),
        })
    }

    /// Whether `chat_id` is being deleted.
    pub fn is_deleting(&self, chat_id: &str) -> bool {
        self.deleting.lock().map(|deleting| deleting.contains(chat_id)).unwrap_or(true)
    }

    /// Start deleting `chat_id`, closing admission until the release runs.
    ///
    /// Refuses a second concurrent delete of the same chat, as TS throws
    /// "This chat is already being deleted.".
    pub fn begin(&self, chat_id: &str) -> Result<ChatDeletionRelease<'_>, String> {
        let mut deleting = self.deleting.lock().map_err(|_| "The chat deletion gate is unavailable.".to_owned())?;
        if !deleting.insert(chat_id.to_owned()) {
            return Err("This chat is already being deleted.".to_owned());
        }
        Ok(ChatDeletionRelease { gate: self, chat_id: chat_id.to_owned(), released: AtomicBool::new(false) })
    }
}
