//! What Quick Chat's window does when a reply ended: it shows the chat as it was saved.

use aiden_json::Value;

use super::{QuickChatWindow, chat_from_store_object, drain_queued_follow_up};

/// How long a reply that ended waits for its chat to be readable.
pub(super) const READ_REPLY_FOR_MS: i64 = 5_000;

impl QuickChatWindow {
    /// Shows the saved chat once its reply ended. A chat that can't be read for a moment leaves the
    /// reply as it streamed, and the next poll tries again.
    pub(super) fn finish_turn_from_store(&mut self, chat_id: &str, turn_error: Option<&String>) {
        let read = self.bridge.runtime().map(|rt| rt.chats.get(chat_id));
        let unreadable = matches!(read, Some(Err(_)));
        if unreadable {
            let now = self.bridge.now();
            if now - *self.unread_since.get_or_insert(now) < READ_REPLY_FOR_MS {
                return;
            }
        }
        self.unread_since = None;
        self.turn_seen_live = false;
        self.pending_turn_start = false;
        self.state.clear_stream();

        let stored = read.and_then(Result::ok).flatten();
        if let Some(obj) = &stored {
            self.state.chat = Some(chat_from_store_object(obj));
        }
        if unreadable {
            self.state.error =
                Some("The reply is saved, but this chat couldn’t be read. Open it in Aiden to see it.".to_owned());
        }
        if let Some(error) = turn_error {
            let last = stored
                .as_ref()
                .and_then(|obj| obj.get("messages"))
                .and_then(Value::as_array)
                .and_then(|messages| messages.last())
                .and_then(Value::as_object);
            let persisted_failure = last.is_some_and(|m| {
                m.get("role").and_then(Value::as_str) == Some("assistant") && m.get("providerFailure").is_some()
            });
            if !persisted_failure {
                self.state.error = Some(error.clone());
            }
        }
        drain_queued_follow_up(self);
    }
}
