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

/// Refuses a delete the host cannot allow yet; its message is shown to the person.
pub type ChatDeleteGuard = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// The chat store with the shared deletion gate around `remove`.
pub struct GatedChats {
    store: Arc<ChatStore>,
    gate: Arc<ChatDeletionGate>,
    on_deleted: OnChatDeleted,
    guard: Option<ChatDeleteGuard>,
    before_delete: Option<OnChatDeleted>,
}

impl GatedChats {
    /// `store` whose deletes hold `gate` and run `on_deleted` before releasing it.
    pub fn new(store: Arc<ChatStore>, gate: Arc<ChatDeletionGate>, on_deleted: OnChatDeleted) -> Self {
        Self { store, gate, on_deleted, guard: None, before_delete: None }
    }

    /// Asks `guard` before any delete starts.
    pub fn with_guard(mut self, guard: ChatDeleteGuard) -> Self {
        self.guard = Some(guard);
        self
    }

    /// Runs `hook` after the deletion gate closes admission and before the chat is removed
    /// (e.g., draining per-chat post-turn settlement writes).
    pub fn with_before_delete(mut self, hook: OnChatDeleted) -> Self {
        self.before_delete = Some(hook);
        self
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
        if let Some(guard) = &self.guard {
            guard(chat_id).map_err(|message| HostError::service(ErrorCode::OperationInProgress, message, 409))?;
        }
        let deletion = self.gate.begin(chat_id).map_err(|_| deleting())?;
        if let Some(before_delete) = &self.before_delete {
            std::thread::scope(|scope| {
                drop(scope.spawn(|| before_delete(chat_id)).join());
            });
        }
        let removed = ChatBackend::remove(&*self.store, chat_id, revision);
        if removed.is_ok() {
            // Journal stores may drive their own runtime, so the cleanup runs off the handler's.
            std::thread::scope(|scope| {
                drop(scope.spawn(|| (self.on_deleted)(chat_id)).join());
            });
        }
        deletion.release();
        removed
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
fn deleting() -> HostError {
    HostError::service(ErrorCode::OperationInProgress, "This chat is being deleted.", 409)
}
