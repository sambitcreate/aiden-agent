//! Renderer Bot message contract: `renderer/shared/bot-messages.ts`.
//!
//! The limits, request-id grammar, turn kinds, chain rule, status rows and their user-visible
//! lines are shared by the courier, the ledger, the `message_bot` tool and the renderer.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

/// The `message_bot` tool name.
pub const BOT_MESSAGE_TOOL_NAME: &str = "message_bot";
/// Request-id prefix for a Bot message turn.
pub const BOT_MESSAGE_REQUEST_PREFIX: &str = "bot:";
pub use aiden_shared::bots::messages::BOT_CHAT_BRIDGE_REQUEST_PREFIX;
/// Request-id prefix for a Bot reply turn.
pub const BOT_REPLY_REQUEST_PREFIX: &str = "botreply:";
/// Transcript entry kind of a Bot message status row.
pub const BOT_MESSAGE_STATUS_ENTRY_KIND: &str = "aiden.bot-message-status";

/// `BOT_MESSAGE_LIMITS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotMessageLimits {
    /// Maximum characters in one message.
    pub message_chars: usize,
    /// Maximum characters in one reply.
    pub reply_chars: usize,
    /// Unfinished deliveries one sender may have at once.
    pub in_flight_per_sender: usize,
    /// Sends in one burst window before the cooldown starts.
    pub burst_count: usize,
    /// Rolling burst window.
    pub burst_window_ms: i64,
    /// Cooldown after a burst.
    pub cooldown_ms: i64,
    /// Sends per Bot pair per local day.
    pub daily_per_pair: i64,
    /// Lifetime of one delivery.
    pub window_ms: i64,
    /// Peer rows the tool lists.
    pub roster_size: usize,
}

/// `BOT_MESSAGE_LIMITS`.
pub const BOT_MESSAGE_LIMITS: BotMessageLimits = BotMessageLimits {
    message_chars: 4000,
    reply_chars: 8000,
    in_flight_per_sender: 3,
    burst_count: 20,
    burst_window_ms: 5 * 60000,
    cooldown_ms: 10 * 60000,
    daily_per_pair: 30,
    window_ms: 30 * 60000,
    roster_size: 12,
};

/// `botMessageRequestId`.
pub fn bot_message_request_id(from_bot_id: &str, hop: u8, delivery_id: &str) -> String {
    format!("{BOT_MESSAGE_REQUEST_PREFIX}{from_bot_id}:{hop}:{delivery_id}")
}

/// `botReplyRequestId`.
pub fn bot_reply_request_id(delivery_id: &str) -> String {
    format!("{BOT_REPLY_REQUEST_PREFIX}{delivery_id}")
}

/// The turn a request id names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotMessageTurnKind {
    /// A turn the person started.
    Person,
    /// A turn serving a Bot message.
    Message {
        /// The sending Bot.
        from_bot_id: String,
        /// 1 for an origin message, 2 for a nested one.
        hop: u8,
        /// The delivery.
        delivery_id: String,
    },
    /// A turn serving a Bot reply.
    Reply {
        /// The delivery.
        delivery_id: String,
    },
    /// A turn that cannot carry Bot messages (routine, retired channel, introduction).
    Unattended,
}

fn hex_digit(byte: u8) -> bool {
    byte.is_ascii_hexdigit()
}

/// The UUID shape the shared contract accepts (`/^[\da-f]{8}-...$/iu`).
pub fn is_bot_message_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes[8] == b'-'
        && bytes[13] == b'-'
        && bytes[18] == b'-'
        && bytes[23] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| if matches!(index, 8 | 13 | 18 | 23) { *byte == b'-' } else { hex_digit(*byte) })
}

/// `isBotMessageRequestId`.
pub fn is_bot_message_request_id(id: Option<&str>) -> bool {
    id.is_some_and(|id| id.starts_with(BOT_MESSAGE_REQUEST_PREFIX) || id.starts_with(BOT_REPLY_REQUEST_PREFIX))
}

/// `botMessageTurnOf`.
pub fn bot_message_turn_of(id: Option<&str>) -> BotMessageTurnKind {
    let Some(id) = id else { return BotMessageTurnKind::Person };
    if let Some(rest) = id.strip_prefix(BOT_REPLY_REQUEST_PREFIX) {
        return if is_bot_message_uuid(rest) {
            BotMessageTurnKind::Reply { delivery_id: rest.to_owned() }
        } else {
            BotMessageTurnKind::Unattended
        };
    }
    if let Some(rest) = id.strip_prefix(BOT_MESSAGE_REQUEST_PREFIX) {
        let Some(last) = rest.rfind(':') else { return BotMessageTurnKind::Unattended };
        let Some(previous) = rest[..last].rfind(':') else { return BotMessageTurnKind::Unattended };
        let delivery_id = &rest[last + 1..];
        let hop = &rest[previous + 1..last];
        let from_bot_id = &rest[..previous];
        return if !from_bot_id.is_empty() && (hop == "1" || hop == "2") && is_bot_message_uuid(delivery_id) {
            BotMessageTurnKind::Message {
                from_bot_id: from_bot_id.to_owned(),
                hop: if hop == "1" { 1 } else { 2 },
                delivery_id: delivery_id.to_owned(),
            }
        } else {
            BotMessageTurnKind::Unattended
        };
    }
    let unattended =
        ["routine:", "tg:", "intro:", BOT_CHAT_BRIDGE_REQUEST_PREFIX].iter().any(|prefix| id.starts_with(prefix));
    if unattended { BotMessageTurnKind::Unattended } else { BotMessageTurnKind::Person }
}

/// `BotMessageChain`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotMessageChain {
    /// This turn may send.
    CanSend {
        /// 1 for an origin message, 2 for a reply to a Bot.
        hop: u8,
        /// The message this send continues, when nested.
        parent_delivery_id: Option<String>,
        /// Bots already in the exchange.
        chain: Vec<String>,
    },
    /// Messaging is off for this turn.
    TooDeep,
}

/// `botMessageChainOf`.
pub fn bot_message_chain_of(ids: &[Option<String>]) -> BotMessageChain {
    if ids.is_empty() {
        return BotMessageChain::TooDeep;
    }
    let mut parent: Option<(String, String)> = None;
    for id in ids {
        match bot_message_turn_of(id.as_deref()) {
            BotMessageTurnKind::Person => continue,
            BotMessageTurnKind::Message { from_bot_id, hop, delivery_id }
                if hop == 1
                    && parent.as_ref().is_none_or(|(saved_delivery, saved_from)| {
                        *saved_delivery == delivery_id && *saved_from == from_bot_id
                    }) =>
            {
                parent = Some((delivery_id, from_bot_id));
            }
            _ => return BotMessageChain::TooDeep,
        }
    }
    match parent {
        Some((delivery_id, from_bot_id)) => {
            BotMessageChain::CanSend { hop: 2, parent_delivery_id: Some(delivery_id), chain: vec![from_bot_id] }
        }
        None => BotMessageChain::CanSend { hop: 1, parent_delivery_id: None, chain: Vec::new() },
    }
}

/// The outcome of one delivery as the status row shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotMessageStatusOutcome {
    /// A Bot is waiting for an approval.
    WaitingApproval,
    /// The Bot answered `[SILENT]`.
    Silent,
    /// The delivery passed its deadline.
    Expired,
    /// Nobody approved the action the Bot needed.
    GaveUp,
    /// The Bot could not answer.
    Failed,
    /// The answer was saved while its Bot was paused.
    RepliedWhilePaused,
}

impl BotMessageStatusOutcome {
    /// The TS wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WaitingApproval => "waiting_approval",
            Self::Silent => "silent",
            Self::Expired => "expired",
            Self::GaveUp => "gave_up",
            Self::Failed => "failed",
            Self::RepliedWhilePaused => "replied_while_paused",
        }
    }

    /// Parse the TS wire string.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "waiting_approval" => Self::WaitingApproval,
            "silent" => Self::Silent,
            "expired" => Self::Expired,
            "gave_up" => Self::GaveUp,
            "failed" => Self::Failed,
            "replied_while_paused" => Self::RepliedWhilePaused,
            _ => return None,
        })
    }
}

/// A delivery outcome, including the plain `replied` the ledger stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotMessageOutcome {
    /// A Bot is waiting for an approval.
    WaitingApproval,
    /// The Bot answered `[SILENT]`.
    Silent,
    /// The delivery passed its deadline.
    Expired,
    /// Nobody approved the action the Bot needed.
    GaveUp,
    /// The Bot could not answer.
    Failed,
    /// The answer was saved while its Bot was paused.
    RepliedWhilePaused,
    /// The Bot replied.
    Replied,
}

impl BotMessageOutcome {
    /// The TS wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WaitingApproval => "waiting_approval",
            Self::Silent => "silent",
            Self::Expired => "expired",
            Self::GaveUp => "gave_up",
            Self::Failed => "failed",
            Self::RepliedWhilePaused => "replied_while_paused",
            Self::Replied => "replied",
        }
    }

    /// Parse the TS wire string.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "waiting_approval" => Self::WaitingApproval,
            "silent" => Self::Silent,
            "expired" => Self::Expired,
            "gave_up" => Self::GaveUp,
            "failed" => Self::Failed,
            "replied_while_paused" => Self::RepliedWhilePaused,
            "replied" => Self::Replied,
            _ => return None,
        })
    }

    /// The status-row form, when this outcome has one.
    pub fn status(self) -> Option<BotMessageStatusOutcome> {
        Some(match self {
            Self::WaitingApproval => BotMessageStatusOutcome::WaitingApproval,
            Self::Silent => BotMessageStatusOutcome::Silent,
            Self::Expired => BotMessageStatusOutcome::Expired,
            Self::GaveUp => BotMessageStatusOutcome::GaveUp,
            Self::Failed => BotMessageStatusOutcome::Failed,
            Self::RepliedWhilePaused => BotMessageStatusOutcome::RepliedWhilePaused,
            Self::Replied => return None,
        })
    }

    /// Whether this outcome can be a delivery's quiet outcome.
    pub fn is_status(self) -> bool {
        self != Self::Replied
    }
}

impl From<BotMessageStatusOutcome> for BotMessageOutcome {
    fn from(outcome: BotMessageStatusOutcome) -> Self {
        match outcome {
            BotMessageStatusOutcome::WaitingApproval => Self::WaitingApproval,
            BotMessageStatusOutcome::Silent => Self::Silent,
            BotMessageStatusOutcome::Expired => Self::Expired,
            BotMessageStatusOutcome::GaveUp => Self::GaveUp,
            BotMessageStatusOutcome::Failed => Self::Failed,
            BotMessageStatusOutcome::RepliedWhilePaused => Self::RepliedWhilePaused,
        }
    }
}

/// `BotMessageStatusEntryData`: one status row's data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotMessageStatusEntryData {
    /// The delivery.
    pub delivery_id: String,
    /// The Bot the row belongs to.
    pub bot_id: String,
    /// The Bot's name.
    pub bot_name: String,
    /// What happened.
    pub outcome: BotMessageStatusOutcome,
    /// The approval wait, when the row belongs to one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wait_id: Option<String>,
    /// The action the person would approve.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// The saved answer, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// The row kind: the asking Bot's row or the replying Bot's row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotMessageRowKind {
    /// The Bot that sent the message.
    Request,
    /// The Bot that replied.
    Reply,
}

/// `botMessageRowLabel`.
pub fn bot_message_row_label(kind: BotMessageRowKind, name: &str) -> String {
    format!("{name} {}", if kind == BotMessageRowKind::Request { "asked" } else { "replied" })
}

/// `botMessageStatusLine`.
pub fn bot_message_status_line(data: &BotMessageStatusEntryData) -> String {
    let bot = &data.bot_name;
    let summary = data.summary.as_deref().unwrap_or("this action");
    match data.outcome {
        BotMessageStatusOutcome::WaitingApproval => format!("{bot} is waiting for you to approve: {summary}"),
        BotMessageStatusOutcome::Silent => format!("{bot} had nothing to add."),
        BotMessageStatusOutcome::Expired => format!("{bot} didn't answer within 30 minutes."),
        BotMessageStatusOutcome::GaveUp => format!("{bot} gave up: nobody approved {summary}."),
        BotMessageStatusOutcome::Failed => format!("{bot} couldn't answer."),
        BotMessageStatusOutcome::RepliedWhilePaused => format!("{bot} replied"),
    }
}

/// `botMessagingEnabled`: `settings?.botMessaging !== false`.
pub fn bot_messaging_enabled(bot_messaging: Option<bool>) -> bool {
    bot_messaging != Some(false)
}

/// `text.slice(0, max)` in UTF-16 code units, as JavaScript counts it.
pub fn utf16_slice(text: &str, max: usize) -> String {
    let mut units = 0usize;
    let mut end = text.len();
    for (index, ch) in text.char_indices() {
        let width = ch.len_utf16();
        if units + width > max {
            end = index;
            break;
        }
        units += width;
    }
    text[..end].to_owned()
}

#[derive(Default)]
struct CancelInner {
    cancelled: AtomicBool,
    listeners: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
}

/// A cloneable cancellation token with synchronous listeners, the Rust seam for `AbortSignal`.
#[derive(Clone, Default)]
pub struct BotMessageCancel {
    inner: Arc<CancelInner>,
}

impl BotMessageCancel {
    /// A fresh token.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the token was cancelled.
    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }

    /// Cancel the token and run every listener once.
    pub fn cancel(&self) {
        if self.inner.cancelled.swap(true, Ordering::SeqCst) {
            return;
        }
        let listeners: Vec<_> = {
            let mut guard = self.inner.listeners.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *guard)
        };
        for listener in listeners {
            listener();
        }
    }

    /// Run `listener` on cancellation (immediately when already cancelled).
    pub fn on_cancel(&self, listener: impl FnOnce() + Send + 'static) {
        if self.is_cancelled() {
            listener();
            return;
        }
        let mut guard = self.inner.listeners.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.is_cancelled() {
            drop(guard);
            listener();
            return;
        }
        guard.push(Box::new(listener));
    }
}

impl std::fmt::Debug for BotMessageCancel {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("BotMessageCancel").field("cancelled", &self.is_cancelled()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DELIVERY: &str = "00112233-4455-4677-8899-aabbccddeeff";

    #[test]
    fn turn_kinds_parse_request_ids() {
        assert_eq!(
            bot_message_turn_of(Some(&bot_message_request_id("J", 1, DELIVERY))),
            BotMessageTurnKind::Message { from_bot_id: "J".to_owned(), hop: 1, delivery_id: DELIVERY.to_owned() }
        );
        assert_eq!(
            bot_message_turn_of(Some(&bot_reply_request_id(DELIVERY))),
            BotMessageTurnKind::Reply { delivery_id: DELIVERY.to_owned() }
        );
        assert_eq!(bot_message_turn_of(Some("person")), BotMessageTurnKind::Person);
        assert_eq!(bot_message_turn_of(Some("routine:r")), BotMessageTurnKind::Unattended);
        assert_eq!(bot_message_turn_of(Some("botreply:nope")), BotMessageTurnKind::Unattended);
        assert!(is_bot_message_request_id(Some("bot:J:1:x")));
        assert!(!is_bot_message_request_id(Some("person")));
    }

    #[test]
    fn chain_allows_one_nested_hop() {
        let origin = bot_message_request_id("J", 1, DELIVERY);
        assert_eq!(
            bot_message_chain_of(&[None]),
            BotMessageChain::CanSend { hop: 1, parent_delivery_id: None, chain: Vec::new() }
        );
        assert_eq!(
            bot_message_chain_of(&[Some(origin)]),
            BotMessageChain::CanSend {
                hop: 2,
                parent_delivery_id: Some(DELIVERY.to_owned()),
                chain: vec!["J".to_owned()],
            }
        );
        assert_eq!(bot_message_chain_of(&[]), BotMessageChain::TooDeep);
        assert_eq!(bot_message_chain_of(&[Some(bot_message_request_id("J", 2, DELIVERY))]), BotMessageChain::TooDeep);
    }

    #[test]
    fn status_lines_match_the_renderer() {
        let mut data = BotMessageStatusEntryData {
            delivery_id: "d".to_owned(),
            bot_id: "B".to_owned(),
            bot_name: "Bee".to_owned(),
            outcome: BotMessageStatusOutcome::GaveUp,
            wait_id: None,
            summary: None,
            text: None,
        };
        assert_eq!(bot_message_status_line(&data), "Bee gave up: nobody approved this action.");
        data.summary = Some("Change it".to_owned());
        assert_eq!(bot_message_status_line(&data), "Bee gave up: nobody approved Change it.");
        data.outcome = BotMessageStatusOutcome::RepliedWhilePaused;
        assert_eq!(bot_message_status_line(&data), "Bee replied");
        assert_eq!(utf16_slice("a😀b", 2), "a");
    }
}
