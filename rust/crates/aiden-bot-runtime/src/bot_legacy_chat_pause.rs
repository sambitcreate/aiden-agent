//! Stopping a paused Bot's legacy chat work (`main/services/bot-runtime/bot-legacy-chat-pause.ts`).

use std::future::Future;
use std::pin::Pin;

/// Port for stopping legacy chats owned by a Bot.
pub trait BotLegacyChatWork: Send + Sync {
    /// Every chat id the Bot owns.
    fn chat_ids(&self, bot_id: &str) -> Pin<Box<dyn Future<Output = Result<Vec<String>, String>> + Send>>;
    /// Stop all running generations on `chat_id`; returns `false` if work was still settling at bound.
    fn stop_chat(&self, chat_id: &str) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send>>;
}

/// Stop and settle the Bot's legacy chat work. Returns an error if any chat did not finish settling.
pub async fn stop_bot_legacy_chat_work(bot_id: &str, work: &dyn BotLegacyChatWork) -> Result<(), String> {
    let chat_ids = work.chat_ids(bot_id).await?;
    let mut unsettled = 0usize;
    for chat_id in chat_ids {
        if !work.stop_chat(&chat_id).await? {
            unsettled += 1;
        }
    }
    if unsettled > 0 {
        return Err(format!("{unsettled} of the Bot's chats were still stopping when the pause finished."));
    }
    Ok(())
}
