//! `main/services/chat-workspace-mutation-gate.ts`: serializes an empty chat's one-time workspace
//! move against the start of a reply.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Chats whose workspace is changing right now.
#[derive(Debug, Clone, Default)]
pub struct ChatWorkspaceMutationGate {
    changing: Arc<Mutex<HashSet<String>>>,
}

/// A move in progress; dropping it ends the move.
#[derive(Debug)]
pub struct ChatWorkspaceMove {
    gate: ChatWorkspaceMutationGate,
    chat_id: String,
}

impl Drop for ChatWorkspaceMove {
    fn drop(&mut self) {
        self.gate.lock().remove(&self.chat_id);
    }
}

impl ChatWorkspaceMutationGate {
    fn lock(&self) -> MutexGuard<'_, HashSet<String>> {
        self.changing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `tryBegin(chatId, busy)`: `None` while a reply runs or starts, or another move does.
    pub fn try_begin(&self, chat_id: &str, busy: bool) -> Option<ChatWorkspaceMove> {
        if busy || !self.lock().insert(chat_id.to_owned()) {
            return None;
        }
        Some(ChatWorkspaceMove { gate: self.clone(), chat_id: chat_id.to_owned() })
    }

    /// `isChanging(chatId)`.
    pub fn is_changing(&self, chat_id: &str) -> bool {
        self.lock().contains(chat_id)
    }
}
