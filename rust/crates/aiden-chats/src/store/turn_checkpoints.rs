//! What a rollback leaves on the reply whose turn it took back.

use aiden_json::Value;

use super::{ChatStore, Policy, Result};

impl ChatStore {
    /// `markTurnCheckpointRolledBack(chatId, turnId, rolledBackAt)`: the reply of `turn_id` says
    /// that its files were put back. Returns whether there was one.
    ///
    /// # Errors
    /// The chat could not be read or written.
    pub fn mark_turn_checkpoint_rolled_back(
        &self,
        chat_id: &str,
        turn_id: &str,
        rolled_back_at_ms: i64,
    ) -> Result<bool> {
        self.shared(&[chat_id], true, |inner| {
            let Some(mut chat) = self.read_chat(inner, chat_id, Policy::Owner)? else { return Ok(false) };
            let mut marked = false;
            let messages = chat.get_mut("messages").and_then(Value::as_array_mut).into_iter().flatten();
            for message in messages.filter_map(Value::as_object_mut) {
                if message.get("role").and_then(Value::as_str) == Some("assistant")
                    && let Some(Value::Object(checkpoint)) = message.get_mut("turnCheckpoint")
                    && checkpoint.get("turnId").and_then(Value::as_str) == Some(turn_id)
                {
                    checkpoint.insert("rolledBackAt", Value::Number(rolled_back_at_ms as f64));
                    marked = true;
                }
            }
            if marked {
                chat.insert("updatedAt", self.now().into());
                self.write_chat_and_meta(inner, &mut chat, &|| Ok(()))?;
            }
            Ok(marked)
        })
    }
}
