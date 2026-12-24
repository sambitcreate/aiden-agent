//! The fakes that close a chat to work for its deletion.

use super::*;

pub(super) struct FollowThrough {
    pub(super) log: Log,
}

impl ChatFollowThrough for FollowThrough {
    fn delete_chat(&self, chat_id: &str) -> AppResult<()> {
        push(&self.log, format!("suppress:{chat_id}"));
        Ok(())
    }
    fn restore_chat(&self, chat_id: &str) {
        push(&self.log, format!("restore:{chat_id}"));
    }
}

/// `attachments: { beginChatDeletion, revokeChat }`.
pub(super) struct AttachmentFence {
    pub(super) opened: Arc<AtomicUsize>,
}

impl ChatAttachmentFence for AttachmentFence {
    fn begin_chat_deletion(&self, _chat_id: &str) -> AppResult<Release> {
        let opened = Arc::clone(&self.opened);
        Ok(Box::new(move || {
            opened.fetch_add(1, Ordering::SeqCst);
        }))
    }
    fn revoke_chat(&self, _chat_id: &str) {}
}
