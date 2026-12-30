//! Where a turn's hooks save that they blocked a prompt.

use std::sync::Arc;

use aiden_chats::store::ChatStore;
use async_trait::async_trait;

/// The saved prompt's `hookBlocked` mark, through the chat store (`chatStore.setPromptHookBlock`).
pub(super) struct ChatStorePromptHookBlocks(pub(super) Arc<ChatStore>);

#[async_trait]
impl aiden_hooks::PromptHookBlockStore for ChatStorePromptHookBlocks {
    async fn set_prompt_hook_block(
        &self,
        chat_id: &str,
        message_id: &str,
        reason: Option<&str>,
    ) -> Result<bool, String> {
        let bounded = reason.map(aiden_hooks::bounded_hook_blocked_reason);
        self.0.set_prompt_hook_block(chat_id, message_id, bounded.as_deref()).map_err(|err| err.to_string())
    }
}

/// A store that is never written (a host without a chat store).
pub(super) struct NoPromptHookBlocks;

#[async_trait]
impl aiden_hooks::PromptHookBlockStore for NoPromptHookBlocks {
    async fn set_prompt_hook_block(&self, _: &str, _: &str, _: Option<&str>) -> Result<bool, String> {
        Ok(false)
    }
}
