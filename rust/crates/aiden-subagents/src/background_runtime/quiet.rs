//! The chats whose helpers' notices must not start a turn: the person pressed Stop there.

use std::collections::HashSet;
use std::sync::{MutexGuard, PoisonError};

use super::BackgroundSubagentNotices;

impl BackgroundSubagentNotices {
    fn quiet_chats(&self) -> MutexGuard<'_, HashSet<String>> {
        self.quiet_chats.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// TS `quietChat`: the person stopped the chat, so its helpers' notices are recorded without
    /// waking it until the person writes there.
    pub fn quiet_chat(&self, chat_id: &str) {
        self.quiet_chats().insert(chat_id.to_owned());
    }

    /// TS `resumeChat`: the person wrote in the chat again.
    pub fn resume_chat(&self, chat_id: &str) {
        self.quiet_chats().remove(chat_id);
    }

    pub fn is_quiet(&self, chat_id: &str) -> bool {
        self.quiet_chats().contains(chat_id)
    }
}
