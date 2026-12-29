//! `DELETE /chats/{id}` on the desktop: a paired phone deletes a chat through the same service as the
//! window (`aiden-remote-chats.ts:3676-3689` calls `chatApplicationService.remove`), so what its
//! replies and helpers still do stops first and everything it left behind goes with it.

use std::cell::Cell;
use std::sync::Arc;

use aiden_chats::application::ChatMutationOptions;
use aiden_chats::deletion::ChatDeletionGate;
use aiden_json::Object;
use aiden_remote_host::HostError;
use aiden_remote_server::chat_deletion::{ChatRemover, deleting};
use aiden_remote_server::chats::assert_chat_revision;

use crate::turns::post_turn::HeldChatDeletion;
use crate::workspace_host::WorkspaceRuntime;

/// Deletes a chat only while the revision a phone names is still the chat's.
pub(crate) fn remover(runtime: Arc<WorkspaceRuntime>, gate: Arc<ChatDeletionGate>) -> ChatRemover {
    Arc::new(move |chat_id: &str, revision: &str| {
        let Some(service) = runtime.chat_application.get() else {
            return Err(HostError::msg("Aiden is closing."));
        };
        let held = HeldChatDeletion::begin(&gate, chat_id).map_err(|_| deleting())?;
        let refused = Cell::new(None);
        let going = Cell::new(false);
        let assert_current = |chat: &Object| {
            // Once the deletion is written down it only goes forward: what the chat's stopped reply
            // still saved must not leave a chat without its history that nothing can open.
            if going.get() {
                return Ok(());
            }
            assert_chat_revision(revision, chat).map_err(|error| {
                let message = error.to_string();
                refused.set(Some(error));
                message
            })
        };
        let options = ChatMutationOptions {
            assert_current: Some(&assert_current),
            on_deletion_roll_forward: Some(&|| going.set(true)),
            ..ChatMutationOptions::default()
        };
        let removed = service.deps().remove_chat(chat_id, Some(held), &options);
        removed.map_err(|message| refused.take().unwrap_or_else(|| HostError::msg(message)))
    })
}
