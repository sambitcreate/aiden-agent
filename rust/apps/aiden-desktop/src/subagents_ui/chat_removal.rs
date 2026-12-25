//! A chat's helpers while the chat is being deleted.

use std::sync::Arc;
use std::time::Duration;

use super::DesktopSubagentRuntime;
use super::supervisor_bridge::background_host;

/// `CHAT_CANCEL_SETTLEMENT_GRACE_MS`.
const SETTLEMENT_GRACE: Duration = Duration::from_secs(5);
/// How often the wait looks again (`waitForChatSettlement`).
const SETTLEMENT_POLL: Duration = Duration::from_millis(25);

impl DesktopSubagentRuntime {
    /// main `llmClient.cancelChat(chatId)`, the helpers' half: stops every helper of the chat, those in
    /// the background too, and waits for them. Their open cards are refused with them, and no call of
    /// theirs is open any more, so their history can be deleted. `false` when one did not stop in time.
    pub(crate) async fn stop_chat_helpers(self: &Arc<Self>, chat_id: &str) -> bool {
        let registry = self.runtime_registry();
        registry.abort_chat_now(chat_id);
        let host = background_host::existing_host(self);
        let settled = async {
            if let Some(host) = host
                && let Err(error) = host.coordinator().chat_deleted(chat_id).await
            {
                eprintln!("aiden: could not record that a deleted chat's helpers stopped: {error}");
            }
            while registry.has_chat_children_now(chat_id) {
                tokio::time::sleep(SETTLEMENT_POLL).await;
            }
        };
        tokio::time::timeout(SETTLEMENT_GRACE, settled).await.is_ok()
    }
}
