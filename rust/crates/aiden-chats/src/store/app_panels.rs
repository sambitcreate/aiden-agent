//! Settings cards an early Rust version kept beside the chats, put into the replies that hold them now.

use std::collections::HashSet;

use aiden_json::{Object, Value};
use aiden_shared::app_controls::{MAX_APP_CONTROL_PANELS, stored_app_control_panels};

use super::{ChatStore, Policy, Result, messages_of};

/// The cards of `message`; `None` when it has some this version cannot read.
fn cards_of(message: &Object) -> Option<Vec<Value>> {
    let cards = message.get("appPanels");
    if cards.is_none() { Some(Vec::new()) } else { stored_app_control_panels(cards) }
}

fn id_of(card: &Value) -> Option<&str> {
    card.get("id").and_then(Value::as_str)
}

impl ChatStore {
    /// Adds settings cards to the chat's last replies, the newest first. Cards the chat already has
    /// are not added again. Returns the cards no reply had room for, or `None` without such a chat.
    ///
    /// # Errors
    /// The chat could not be read or written.
    pub fn add_app_panels(&self, chat_id: &str, cards: &[Value]) -> Result<Option<Vec<Value>>> {
        self.shared(&[chat_id], true, |inner| {
            let Some(mut chat) = self.read_chat(inner, chat_id, Policy::Owner)? else { return Ok(None) };
            let known: HashSet<String> = messages_of(&chat)
                .iter()
                .filter_map(|message| cards_of(message.as_object()?))
                .flatten()
                .filter_map(|card| id_of(&card).map(str::to_owned))
                .collect();
            let mut left: Vec<Value> =
                cards.iter().filter(|card| id_of(card).is_some_and(|id| !known.contains(id))).cloned().collect();
            let mut changed = false;
            let messages = chat.get_mut("messages").and_then(Value::as_array_mut).into_iter().flatten();
            for message in messages.rev().filter_map(Value::as_object_mut) {
                if left.is_empty() {
                    break;
                }
                if message.get("role").and_then(Value::as_str) != Some("assistant") {
                    continue;
                }
                let Some(mut shown) = cards_of(message) else { continue };
                let room = MAX_APP_CONTROL_PANELS.saturating_sub(shown.len()).min(left.len());
                if room > 0 {
                    // The last cards belong to the last reply.
                    shown.extend(left.split_off(left.len() - room));
                    message.insert("appPanels", Value::Array(shown));
                    changed = true;
                }
            }
            if changed {
                self.write_chat_and_meta(inner, &mut chat, &|| Ok(()))?;
            }
            Ok(Some(left))
        })
    }
}
