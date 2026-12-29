//! The shared chat deletion behind `DELETE /chats/{id}` (`createDaemonChats`' `deletion` in
//! `packages/cli/src/daemon-chats.ts`, `chatApplicationService.delete` on the desktop): a
//! [`ChatDeletionGate`] closes turn admission and forks while a chat and its runtime journals are
//! deleted, and the host drops the deleted chat's journal and tool-effect records.

use std::sync::Arc;

use aiden_chats::deletion::ChatDeletionGate;
use aiden_chats::store::ChatStore;
use aiden_json::{Object, Value};
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::ErrorCode;

use crate::chats::ChatBackend;

/// What a host drops once a chat's delete landed (its journal, tool effects, window state).
pub type OnChatDeleted = Arc<dyn Fn(&str) + Send + Sync>;

/// Deletes the chat with everything the host keeps of it, while the named revision is still the
/// chat's. It closes the chat to new turns itself.
pub type ChatRemover = Arc<dyn Fn(&str, &str) -> HostResult<()> + Send + Sync>;

/// The chat store with the shared deletion gate around `remove`.
pub struct GatedChats {
    store: Arc<ChatStore>,
    gate: Arc<ChatDeletionGate>,
    on_deleted: OnChatDeleted,
    remover: Option<ChatRemover>,
}

impl GatedChats {
    /// `store` whose deletes hold `gate` and run `on_deleted` before releasing it.
    pub fn new(store: Arc<ChatStore>, gate: Arc<ChatDeletionGate>, on_deleted: OnChatDeleted) -> Self {
        Self { store, gate, on_deleted, remover: None }
    }

    /// Deletes through the host's own chat service instead of the store alone.
    pub fn with_remover(mut self, remover: ChatRemover) -> Self {
        self.remover = Some(remover);
        self
    }

    fn remove_from_store(&self, chat_id: &str, revision: &str) -> HostResult<()> {
        let deletion = self.gate.begin(chat_id).map_err(|_| deleting())?;
        let removed = ChatBackend::remove(&*self.store, chat_id, revision);
        if removed.is_ok() {
            (self.on_deleted)(chat_id);
        }
        deletion.release();
        removed
    }
}

impl ChatBackend for GatedChats {
    fn list_summary_metadata(&self) -> HostResult<Vec<Object>> {
        ChatBackend::list_summary_metadata(&*self.store)
    }

    fn list_all(&self) -> HostResult<Vec<Object>> {
        ChatBackend::list_all(&*self.store)
    }

    fn list_regular(&self, workspace_id: Option<&str>) -> HostResult<Vec<Object>> {
        ChatBackend::list_regular(&*self.store, workspace_id)
    }

    fn get(&self, chat_id: &str) -> HostResult<Option<Object>> {
        ChatBackend::get(&*self.store, chat_id)
    }

    fn create(&self, workspace_id: &str, provider_id: Option<&str>, model: Option<&str>) -> HostResult<Object> {
        ChatBackend::create(&*self.store, workspace_id, provider_id, model)
    }

    fn create_with(
        &self,
        workspace_id: &str,
        provider_id: Option<&str>,
        model: Option<&str>,
        options: &crate::chats::ChatCreateOptions,
    ) -> HostResult<Object> {
        ChatBackend::create_with(&*self.store, workspace_id, provider_id, model, options)
    }

    fn append(&self, chat_id: &str, message: &Value, provider_id: &str, model: &str) -> HostResult<Object> {
        if self.gate.is_deleting(chat_id) {
            return Err(deleting());
        }
        ChatBackend::append(&*self.store, chat_id, message, provider_id, model)
    }

    fn rename(&self, chat_id: &str, title: &str, revision: &str) -> HostResult<Object> {
        ChatBackend::rename(&*self.store, chat_id, title, revision)
    }

    /// `deletion.begin(id)` before the first delete; released once the chat and its journals
    /// settled, so no turn is admitted in between.
    fn remove(&self, chat_id: &str, revision: &str) -> HostResult<()> {
        // Journal stores may drive their own runtime, so the delete runs off the handler's.
        std::thread::scope(|scope| {
            let delete = scope.spawn(|| match &self.remover {
                Some(remover) => remover(chat_id, revision).inspect(|()| (self.on_deleted)(chat_id)),
                None => self.remove_from_store(chat_id, revision),
            });
            delete.join().unwrap_or_else(|_| Err(HostError::msg("Aiden could not delete this chat.")))
        })
    }

    fn read_image(&self, sha256: &str, size: u64) -> HostResult<Option<Vec<u8>>> {
        ChatBackend::read_image(&*self.store, sha256, size)
    }

    fn append_with_thinking_level(
        &self,
        chat_id: &str,
        message: &Value,
        provider_id: &str,
        model: &str,
        thinking_level: Option<&str>,
    ) -> HostResult<Object> {
        if self.gate.is_deleting(chat_id) {
            return Err(deleting());
        }
        ChatBackend::append_with_thinking_level(&*self.store, chat_id, message, provider_id, model, thinking_level)
    }

    fn move_empty(&self, chat_id: &str, workspace_id: &str, revision: &str) -> HostResult<Object> {
        ChatBackend::move_empty(&*self.store, chat_id, workspace_id, revision)
    }
}

/// `This chat is already being deleted.` as a retryable conflict.
pub fn deleting() -> HostError {
    HostError::service(ErrorCode::OperationInProgress, "This chat is being deleted.", 409)
}
