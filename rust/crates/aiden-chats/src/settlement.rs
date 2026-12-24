//! Constant-size terminal turn settlement delta contract and fail-closed O(1) cache merger
//! (`renderer/lib/chat-settlement.ts`, origin/main `#1165`).

use aiden_json::{Object, Value};

/// Constant-size terminal settlement payload carried on `chat:done` / `chat:error` events.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatTurnSettlement {
    pub chat_id: String,
    pub message: Option<Object>,
    pub meta: Object,
    pub summary_revision: Option<String>,
    pub previous_summary_revision: Option<String>,
    pub message_count: usize,
}

impl ChatTurnSettlement {
    /// Serializes to the wire JSON object shape expected by renderer/Remote consumers.
    pub fn to_object(&self) -> Object {
        let mut obj = Object::new();
        obj.insert("chatId", self.chat_id.clone().into());
        if let Some(message) = &self.message {
            obj.insert("message", Value::Object(message.clone()));
        }
        obj.insert("meta", Value::Object(self.meta.clone()));
        if let Some(rev) = &self.summary_revision {
            obj.insert("summaryRevision", rev.clone().into());
        }
        if let Some(prev) = &self.previous_summary_revision {
            obj.insert("previousSummaryRevision", prev.clone().into());
        }
        obj.insert("messageCount", (self.message_count as f64).into());
        obj
    }

    /// Parses a wire JSON object produced by [`Self::to_object`].
    pub fn from_object(obj: &Object) -> Option<Self> {
        let chat_id = obj.get("chatId")?.as_str()?.to_owned();
        let meta = obj.get("meta")?.as_object()?.clone();
        let message = obj.get("message").and_then(Value::as_object).cloned();
        let summary_revision = obj.get("summaryRevision").and_then(Value::as_str).map(str::to_owned);
        let previous_summary_revision = obj.get("previousSummaryRevision").and_then(Value::as_str).map(str::to_owned);
        let raw_count = obj.get("messageCount")?.as_f64()?;
        if !raw_count.is_finite() || raw_count < 0.0 || raw_count.fract() != 0.0 {
            return None;
        }
        Some(Self {
            chat_id,
            message,
            meta,
            summary_revision,
            previous_summary_revision,
            message_count: raw_count as usize,
        })
    }
}

/// What the merge needs to know of the chat a window already shows. Holding this instead of the
/// chat keeps no second copy of it alive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSettlementHead {
    pub chat_id: String,
    pub summary_revision: Option<String>,
    pub message_count: usize,
    pub last_message_id: Option<String>,
}

impl ChatSettlementHead {
    /// The head of a saved chat.
    pub fn of(chat: &Object) -> Self {
        let text = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_owned);
        let messages = chat.get("messages").and_then(Value::as_array);
        Self {
            chat_id: text(chat.get("id")).unwrap_or_default(),
            summary_revision: text(chat.get("summaryRevision")),
            message_count: messages.map_or(0, Vec::len),
            last_message_id: text(messages.and_then(|list| list.last()).and_then(|message| message.get("id"))),
        }
    }
}

/// Why [`apply_chat_turn_settlement`] refused a settlement; the caller reads the chat again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatSettlementRejection {
    MissingCache,
    ChatIdMismatch,
    CountMismatch,
    RevisionMismatch,
}

/// What an accepted settlement does to the messages the window holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatSettlementMerge {
    /// The settled message joins the end.
    Append,
    /// The settled message is already the last one: it takes its place.
    ReplaceLast,
    /// The turn saved no message.
    MetaOnly,
}

/// Applies a settled turn to the head of the chat a window shows, without reading or copying the
/// chat (`applyChatTurnSettlement`; this port has no windowed chats, so it has only the
/// full-chat cases). The head moves only when the message count and the summary revision prove
/// that nothing else changed the chat; otherwise it stays as it was.
pub fn apply_chat_turn_settlement(
    cached: Option<&mut ChatSettlementHead>,
    settlement: &ChatTurnSettlement,
) -> Result<ChatSettlementMerge, ChatSettlementRejection> {
    let cached = cached.ok_or(ChatSettlementRejection::MissingCache)?;
    if cached.chat_id != settlement.chat_id {
        return Err(ChatSettlementRejection::ChatIdMismatch);
    }
    // Equal counts alone cannot show that an old chat without a revision is unchanged.
    let current = cached.summary_revision.as_deref().filter(|revision| !revision.is_empty());
    let settled = settlement.summary_revision.as_deref().filter(|revision| !revision.is_empty());
    let (Some(current), Some(settled)) = (current, settled) else {
        return Err(ChatSettlementRejection::RevisionMismatch);
    };
    let previous = settlement.previous_summary_revision.as_deref().filter(|revision| !revision.is_empty());
    let incoming = settlement.message.as_ref().map(|message| message.get("id").and_then(Value::as_str));
    let replayed = incoming.is_some_and(|id| id.is_some() && id == cached.last_message_id.as_deref());
    let (merge, count, matches) = match incoming {
        Some(_) if replayed => (ChatSettlementMerge::ReplaceLast, cached.message_count, current == settled),
        Some(_) => (
            ChatSettlementMerge::Append,
            cached.message_count + 1,
            previous == Some(current) && previous != Some(settled),
        ),
        None => (ChatSettlementMerge::MetaOnly, cached.message_count, previous == Some(current) || current == settled),
    };
    if count != settlement.message_count {
        return Err(ChatSettlementRejection::CountMismatch);
    }
    if !matches {
        return Err(ChatSettlementRejection::RevisionMismatch);
    }
    if let Some(id) = incoming {
        cached.last_message_id = id.map(str::to_owned);
    }
    cached.summary_revision = Some(settled.to_owned());
    cached.message_count = count;
    Ok(merge)
}
