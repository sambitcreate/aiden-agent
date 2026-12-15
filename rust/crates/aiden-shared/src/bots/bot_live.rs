//! The Bot transcript's person-facing reply rules (`renderer/shared/bot-live.ts`: peer attention,
//! `botLastReplyAt`, `botRecentReplyTimes` and the preview text).

use super::util::js_trim;
use std::collections::{HashMap, HashSet};

/// `BOT_RECENT_REPLY_LIMIT`.
pub const BOT_RECENT_REPLY_LIMIT: usize = 100;
/// `BOT_FAILED_TURN_TEXT`.
pub const BOT_FAILED_TURN_TEXT: &str = "I couldn't finish that reply.";

/// `BotPeerMessageKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotPeerMessageKind {
    /// `"request"`.
    Request,
    /// `"question"`.
    Question,
    /// `"status"`.
    Status,
    /// `"fyi"`.
    Fyi,
    /// `"result"`.
    Result,
}

/// `BotPeerDirection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotPeerDirection {
    /// `"sent"`.
    Sent,
    /// `"received"`.
    Received,
}

/// `BotTranscriptEntry`: the transcript shapes the preview and unread logic read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotTranscriptEntry {
    /// The person's message.
    User {
        /// Entry id.
        id: String,
        /// Text.
        text: String,
        /// Attached image count.
        image_count: u32,
        /// Arrival time.
        at: Option<i64>,
    },
    /// The Bot's reply.
    Assistant {
        /// Entry id.
        id: String,
        /// Text.
        text: String,
        /// Arrival time.
        at: Option<i64>,
    },
    /// A routine input row.
    Routine {
        /// Entry id.
        id: String,
        /// Label.
        label: String,
        /// Text.
        text: String,
        /// Arrival time.
        at: Option<i64>,
    },
    /// A peer Bot exchange row.
    Peer {
        /// Entry id.
        id: String,
        /// Exchange id.
        exchange_id: String,
        /// Direction.
        direction: BotPeerDirection,
        /// Peer Bot id.
        peer_bot_id: String,
        /// Peer name.
        peer_name: String,
        /// Message kind.
        message_kind: BotPeerMessageKind,
        /// Final marker (a result row that seals the exchange).
        final_marker: bool,
        /// Arrival time.
        at: Option<i64>,
    },
    /// Any other entry (tool result, notice, hand-off result, …).
    Other {
        /// Entry id.
        id: String,
        /// Arrival time.
        at: Option<i64>,
    },
}

impl BotTranscriptEntry {
    /// The entry id.
    pub fn id(&self) -> &str {
        match self {
            Self::User { id, .. }
            | Self::Assistant { id, .. }
            | Self::Routine { id, .. }
            | Self::Peer { id, .. }
            | Self::Other { id, .. } => id,
        }
    }

    /// The entry's arrival time.
    pub fn at(&self) -> Option<i64> {
        match self {
            Self::User { at, .. }
            | Self::Assistant { at, .. }
            | Self::Routine { at, .. }
            | Self::Peer { at, .. }
            | Self::Other { at, .. } => *at,
        }
    }
}

struct PeerAttention {
    quiet: HashSet<String>,
    finals: HashMap<String, (String, Option<i64>)>,
}

fn peer_attention(entries: &[BotTranscriptEntry]) -> PeerAttention {
    let mut quiet = HashSet::new();
    let mut finals = HashMap::new();
    let mut returns: HashMap<String, (usize, usize)> = HashMap::new();
    let mut start = 0usize;
    let mut unattended = false;
    let mut active_return: Option<String> = None;
    for (index, entry) in entries.iter().enumerate() {
        let input = match entry {
            BotTranscriptEntry::User { .. } | BotTranscriptEntry::Routine { .. } => true,
            BotTranscriptEntry::Peer { final_marker, direction, message_kind, .. } => {
                !*final_marker
                    && *direction == BotPeerDirection::Received
                    && matches!(
                        message_kind,
                        BotPeerMessageKind::Request | BotPeerMessageKind::Question | BotPeerMessageKind::Result
                    )
            }
            _ => false,
        };
        if input {
            if let Some(key) = active_return.take()
                && let Some(range) = returns.get_mut(&key)
            {
                range.1 = index;
            }
            start = index;
            unattended = matches!(entry, BotTranscriptEntry::Peer { .. });
            if let BotTranscriptEntry::Peer { exchange_id, message_kind, .. } = entry
                && *message_kind == BotPeerMessageKind::Result
            {
                active_return = Some(exchange_id.clone());
                returns.insert(exchange_id.clone(), (index, entries.len()));
            }
        }
        if let BotTranscriptEntry::Peer { direction, message_kind, .. } = entry
            && *direction == BotPeerDirection::Sent
            && matches!(message_kind, BotPeerMessageKind::Request | BotPeerMessageKind::Question)
        {
            unattended = true;
            for previous in &entries[start..index] {
                if matches!(previous, BotTranscriptEntry::Assistant { .. }) {
                    quiet.insert(previous.id().to_owned());
                }
            }
        }
        if matches!(entry, BotTranscriptEntry::Assistant { .. }) && unattended {
            quiet.insert(entry.id().to_owned());
        }
        if let BotTranscriptEntry::Peer { id, exchange_id, final_marker: true, at, .. } = entry {
            let range = returns.get(exchange_id).copied();
            let mut answer: Option<(&str, Option<i64>)> = None;
            if let Some((range_start, range_end)) = range {
                for candidate in &entries[range_start + 1..range_end.min(index)] {
                    if let BotTranscriptEntry::Assistant { text, at, .. } = candidate
                        && !js_trim(text).is_empty()
                    {
                        answer = Some((text.as_str(), *at));
                    }
                }
            }
            let (text, answer_at) =
                answer.map_or_else(|| ("Delegated task update".to_owned(), None), |(text, at)| (text.to_owned(), at));
            finals.insert(id.clone(), (text, at.or(answer_at)));
        }
    }
    PeerAttention { quiet, finals }
}

/// `botLastReplyAt`: the newest person-facing reply; peer intermediates do not create unread
/// attention.
pub fn bot_last_reply_at(entries: &[BotTranscriptEntry]) -> Option<i64> {
    let attention = peer_attention(entries);
    for entry in entries.iter().rev() {
        if let Some((_, Some(at))) = attention.finals.get(entry.id()) {
            return Some(*at);
        }
        if let BotTranscriptEntry::Assistant { id, text, at: Some(at) } = entry
            && !attention.quiet.contains(id)
            && !js_trim(text).is_empty()
        {
            return Some(*at);
        }
    }
    None
}

/// `botRecentReplyTimes`: when the newest person-facing replies arrived, newest first.
pub fn bot_recent_reply_times(entries: &[BotTranscriptEntry], limit: usize) -> Vec<i64> {
    let attention = peer_attention(entries);
    let mut times = Vec::new();
    for entry in entries.iter().rev() {
        if times.len() >= limit {
            break;
        }
        if let Some((_, Some(at))) = attention.finals.get(entry.id()) {
            times.push(*at);
        } else if let BotTranscriptEntry::Assistant { id, text, at: Some(at) } = entry
            && !attention.quiet.contains(id)
            && !js_trim(text).is_empty()
        {
            times.push(*at);
        }
    }
    times
}

/// `botQuestionAnswerText`: the person-facing answer text of a question tool result.
pub fn bot_question_answer_text(details: Option<&aiden_json::Value>) -> Option<String> {
    let text = details?.as_object()?.get("answerText")?.as_str()?;
    (!js_trim(text).is_empty()).then(|| text.to_owned())
}
