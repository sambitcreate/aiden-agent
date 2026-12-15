//! Bot chat store helpers on top of `aiden_chats::store::ChatStore`
//! (`main/services/bot-chat-store.test.ts` + `main/services/chat-store-core.ts`).

use aiden_chats::store::{ChatStore, ChatStoreError};
use aiden_json::{Object, Value};

/// List all chat metadata records bound to `bot_id`.
///
/// Mirrors TS `ChatStore.listByBot(botId)`: durable chats carrying `botId == bot_id`,
/// preserving the single bounded visible-message preview (500 chars) without embedding
/// the `messages` array.
pub fn list_chats_by_bot(store: &ChatStore, bot_id: &str) -> Result<Vec<Object>, ChatStoreError> {
    let all = store.list(None)?;
    Ok(all.into_iter().filter(|chat| chat.get("botId").and_then(Value::as_str) == Some(bot_id)).collect())
}
