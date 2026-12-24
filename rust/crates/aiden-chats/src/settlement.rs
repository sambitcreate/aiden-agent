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

/// Target describing a settled turn that failed an optimistic delta merge + immediate resync,
/// so retained live output only clears once an authoritative read contains it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSettlementResyncTarget {
    pub chat_id: String,
    pub message_id: Option<String>,
    pub summary_revision: Option<String>,
    pub message_count: usize,
}

/// Fail-closed reason why [`apply_chat_turn_settlement`] refused an optimistic merge and requires
/// a full resync via `chats.get`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatSettlementRejectionReason {
    MissingCache,
    ChatIdMismatch,
    CountMismatch,
    RevisionMismatch,
}

impl ChatSettlementRejectionReason {
    /// Wire-compatible snake_case identifier matching TS `ChatSettlementMergeResult["reason"]`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MissingCache => "missing_cache",
            Self::ChatIdMismatch => "chat_id_mismatch",
            Self::CountMismatch => "count_mismatch",
            Self::RevisionMismatch => "revision_mismatch",
        }
    }
}

/// Result of [`apply_chat_turn_settlement`].
#[derive(Debug, Clone, PartialEq)]
pub enum ChatSettlementMergeResult {
    Merged(Object),
    Rejected(ChatSettlementRejectionReason),
}

const MERGED_META_KEYS: &[&str] = &[
    "title",
    "workspaceId",
    "botId",
    "providerId",
    "model",
    "thinkingLevel",
    "lastAssistantAt",
    "lastAssistantSequence",
    "lastAssistantMessageId",
    "lastAssistantFailed",
    "forkedFrom",
    "startedBy",
    "owner",
    "ephemeral",
    "designMode",
    "createdAt",
    "updatedAt",
];

fn merge_chat_meta(cached: &Object, settlement: &ChatTurnSettlement) -> Object {
    let mut merged = cached.clone();
    for key in MERGED_META_KEYS {
        match settlement.meta.get(key) {
            Some(v) => {
                merged.insert(*key, v.clone());
            }
            None => {
                merged.remove(key);
            }
        }
    }
    if let Some(rev) = &settlement.summary_revision {
        merged.insert("summaryRevision", rev.clone().into());
    }
    merged
}

/// Returns `true` once an authoritative chat read contains the settled turn described by `target`,
/// so retained live output can safely clear without dropping visible content.
pub fn chat_includes_settlement_target(chat: Option<&Object>, target: Option<&PendingSettlementResyncTarget>) -> bool {
    let (Some(chat), Some(target)) = (chat, target) else { return false };
    if chat.get("id").and_then(Value::as_str) != Some(target.chat_id.as_str()) {
        return false;
    }
    let messages = chat.get("messages").and_then(Value::as_array);
    if let Some(message_id) = target.message_id.as_deref().filter(|s| !s.is_empty())
        && messages.is_some_and(|list| list.iter().any(|m| m.get("id").and_then(Value::as_str) == Some(message_id)))
    {
        return true;
    }
    if let Some(rev) = target.summary_revision.as_deref().filter(|s| !s.is_empty())
        && chat.get("summaryRevision").and_then(Value::as_str) == Some(rev)
    {
        return true;
    }
    target.message_id.as_deref().is_none_or(str::is_empty) && messages.map_or(0, Vec::len) >= target.message_count
}

/// Applies a constant-size terminal [`ChatTurnSettlement`] delta onto a cached chat in O(1) extra
/// work when message count and summary revision match. Fails closed (`Rejected`) whenever the
/// cache is missing, lacks `summaryRevision`, or has diverged so the caller falls back to a full read.
pub fn apply_chat_turn_settlement(
    cached: Option<&Object>,
    settlement: &ChatTurnSettlement,
) -> ChatSettlementMergeResult {
    let Some(cached) = cached else {
        return ChatSettlementMergeResult::Rejected(ChatSettlementRejectionReason::MissingCache);
    };
    if cached.get("id").and_then(Value::as_str) != Some(settlement.chat_id.as_str()) {
        return ChatSettlementMergeResult::Rejected(ChatSettlementRejectionReason::ChatIdMismatch);
    }
    let cached_rev = cached.get("summaryRevision").and_then(Value::as_str).filter(|s| !s.is_empty());
    let settled_rev = settlement.summary_revision.as_deref().filter(|s| !s.is_empty());
    let (Some(cached_rev), Some(settled_rev)) = (cached_rev, settled_rev) else {
        return ChatSettlementMergeResult::Rejected(ChatSettlementRejectionReason::RevisionMismatch);
    };

    let cached_messages = cached.get("messages").and_then(Value::as_array);
    let cached_len = cached_messages.map_or(0, Vec::len);

    if let Some(incoming) = &settlement.message {
        let incoming_id = incoming.get("id").and_then(Value::as_str);
        let last_cached_id =
            cached_messages.and_then(|list| list.last()).and_then(|m| m.get("id")).and_then(Value::as_str);

        // Idempotent replay: the settled message is already the last message in cache.
        if incoming_id.is_some() && last_cached_id == incoming_id {
            if cached_len != settlement.message_count {
                return ChatSettlementMergeResult::Rejected(ChatSettlementRejectionReason::CountMismatch);
            }
            if cached_rev != settled_rev {
                return ChatSettlementMergeResult::Rejected(ChatSettlementRejectionReason::RevisionMismatch);
            }
            let mut merged = merge_chat_meta(cached, settlement);
            let mut next_messages = cached_messages.cloned().unwrap_or_default();
            if let Some(last) = next_messages.last_mut() {
                *last = Value::Object(incoming.clone());
            }
            merged.insert("messages", Value::Array(next_messages));
            return ChatSettlementMergeResult::Merged(merged);
        }

        if cached_len + 1 != settlement.message_count {
            return ChatSettlementMergeResult::Rejected(ChatSettlementRejectionReason::CountMismatch);
        }
        let prev_rev = settlement.previous_summary_revision.as_deref().filter(|s| !s.is_empty());
        if prev_rev.is_none() || prev_rev != Some(cached_rev) || prev_rev == Some(settled_rev) {
            return ChatSettlementMergeResult::Rejected(ChatSettlementRejectionReason::RevisionMismatch);
        }

        let mut merged = merge_chat_meta(cached, settlement);
        let mut next_messages = Vec::with_capacity(cached_len + 1);
        if let Some(list) = cached_messages {
            next_messages.extend(list.iter().cloned());
        }
        next_messages.push(Value::Object(incoming.clone()));
        merged.insert("messages", Value::Array(next_messages));
        return ChatSettlementMergeResult::Merged(merged);
    }

    // No new assistant message was persisted; validate metadata-only settlement.
    if cached_len != settlement.message_count {
        return ChatSettlementMergeResult::Rejected(ChatSettlementRejectionReason::CountMismatch);
    }
    let prev_rev = settlement.previous_summary_revision.as_deref().filter(|s| !s.is_empty());
    let matches_previous = prev_rev.is_some() && prev_rev == Some(cached_rev);
    let matches_idempotent_current = cached_rev == settled_rev;
    if !matches_previous && !matches_idempotent_current {
        return ChatSettlementMergeResult::Rejected(ChatSettlementRejectionReason::RevisionMismatch);
    }
    ChatSettlementMergeResult::Merged(merge_chat_meta(cached, settlement))
}
