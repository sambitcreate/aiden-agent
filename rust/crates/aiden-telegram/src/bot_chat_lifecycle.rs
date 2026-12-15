//! Port of `main/services/telegram/telegram-bot-chat-lifecycle.ts`.

use std::future::Future;

use crate::types::TelegramBotBinding;

/// Fixed product-safe error copy when deleting an active Telegram Bot backing conversation.
pub const TELEGRAM_BACKING_CHAT_DELETE_BLOCKED_MESSAGE: &str =
    "Disconnect Telegram from this Bot before deleting its Telegram conversation.";

/// Guard preventing deletion of a Bot's active Telegram backing conversation. Binding state that
/// cannot be read blocks the deletion too.
pub async fn assert_telegram_backing_chat_may_be_deleted<F, Fut>(
    bot_id: &str,
    chat_id: &str,
    get_binding: F,
) -> Result<(), String>
where
    F: FnOnce(&str) -> Fut,
    Fut: Future<Output = Result<Option<TelegramBotBinding>, String>>,
{
    let binding = get_binding(bot_id).await?;
    if let Some(binding) = binding
        && binding.enabled
        && binding.backing_chat_id == chat_id
    {
        return Err(TELEGRAM_BACKING_CHAT_DELETE_BLOCKED_MESSAGE.to_owned());
    }
    Ok(())
}
