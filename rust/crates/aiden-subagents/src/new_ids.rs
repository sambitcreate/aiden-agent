//! New ids that a helper's records may carry (`renderer/shared/chat-identity.ts`).

use crate::safe_text::is_safe_subagent_identifier;

/// `newChatUuid`: draws ids until [`is_safe_subagent_identifier`] accepts one. About 1 random UUID in
/// 450 reads as hidden text by chance, and every helper of the chat, turn or workspace with that id
/// would be refused.
pub fn draw_safe_id(mut draw: impl FnMut() -> String) -> String {
    loop {
        let id = draw();
        if is_safe_subagent_identifier(&id) {
            return id;
        }
    }
}

/// [`draw_safe_id`] over random UUIDs.
pub fn new_safe_uuid(ids: &dyn aiden_core::IdSource) -> String {
    draw_safe_id(|| ids.uuid())
}

/// An id source that gives only such ids, for a service that makes a workspace from another crate.
pub struct SafeIds(pub std::sync::Arc<dyn aiden_core::IdSource>);

impl aiden_core::IdSource for SafeIds {
    fn uuid(&self) -> String {
        new_safe_uuid(self.0.as_ref())
    }
}
