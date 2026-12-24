//! Renderer Bot message contract: `renderer/shared/bot-messages.ts`.
//!
//! The limits, request-id grammar, turn kinds, chain rule, status rows and their user-visible
//! lines are shared by the courier, the ledger, the `message_bot` tool and the renderer.

use aiden_json::Value;

/// `BOT_MESSAGE_TOOL_NAME`.
pub const BOT_MESSAGE_TOOL_NAME: &str = "message_bot";
/// `BOT_MESSAGE_REQUEST_PREFIX`.
pub const BOT_MESSAGE_REQUEST_PREFIX: &str = "bot:";
/// `BOT_REPLY_REQUEST_PREFIX`.
pub const BOT_REPLY_REQUEST_PREFIX: &str = "botreply:";
/// `BOT_CHAT_BRIDGE_REQUEST_PREFIX`: a message an ordinary chat sent a Bot with `aiden_bots`.
pub const BOT_CHAT_BRIDGE_REQUEST_PREFIX: &str = "chat-bridge:";
/// `BOT_MESSAGE_STATUS_ENTRY_KIND`.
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
    message_chars: 4_000,
    reply_chars: 8_000,
    in_flight_per_sender: 3,
    burst_count: 20,
    burst_window_ms: 5 * 60_000,
    cooldown_ms: 10 * 60_000,
    daily_per_pair: 30,
    window_ms: 30 * 60_000,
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

/// The request id of one message `chat_id` sends a Bot. Its prefix is what keeps the turn from
/// running as the owner's.
pub fn chat_bridge_request_id(chat_id: &str, message_id: &str) -> String {
    format!("{BOT_CHAT_BRIDGE_REQUEST_PREFIX}{chat_id}:{message_id}")
}

/// `BotMessageTurnKind`.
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
    /// A turn that cannot carry Bot messages (routine, chat bridge, introduction).
    Unattended,
}

fn is_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) { *byte == b'-' } else { byte.is_ascii_hexdigit() }
        })
}

/// `isBotMessageRequestId`.
pub fn is_bot_message_request_id(id: Option<&str>) -> bool {
    id.is_some_and(|id| id.starts_with(BOT_MESSAGE_REQUEST_PREFIX) || id.starts_with(BOT_REPLY_REQUEST_PREFIX))
}

/// `botMessageTurnOf`.
pub fn bot_message_turn_of(id: Option<&str>) -> BotMessageTurnKind {
    let Some(id) = id else { return BotMessageTurnKind::Person };
    if let Some(delivery_id) = id.strip_prefix(BOT_REPLY_REQUEST_PREFIX) {
        return if is_uuid(delivery_id) {
            BotMessageTurnKind::Reply { delivery_id: delivery_id.to_owned() }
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
        if !from_bot_id.is_empty() && (hop == "1" || hop == "2") && is_uuid(delivery_id) {
            return BotMessageTurnKind::Message {
                from_bot_id: from_bot_id.to_owned(),
                hop: if hop == "1" { 1 } else { 2 },
                delivery_id: delivery_id.to_owned(),
            };
        }
        return BotMessageTurnKind::Unattended;
    }
    if ["routine:", "tg:", "intro:", BOT_CHAT_BRIDGE_REQUEST_PREFIX].iter().any(|prefix| id.starts_with(prefix)) {
        BotMessageTurnKind::Unattended
    } else {
        BotMessageTurnKind::Person
    }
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

impl BotMessageChain {
    /// The error code for a refused chain.
    pub const TOO_DEEP_CODE: &'static str = "chain_too_deep";
}

/// `botMessageChainOf`.
pub fn bot_message_chain_of(ids: &[Option<&str>]) -> BotMessageChain {
    if ids.is_empty() {
        return BotMessageChain::TooDeep;
    }
    let mut parent: Option<(String, String)> = None;
    for id in ids {
        match bot_message_turn_of(*id) {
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

/// `BotMessageStatusOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotMessageStatusOutcome {
    /// Waiting for the person to approve send.
    WaitingApproval,
    /// Nothing to add.
    Silent,
    /// Delivery expired.
    Expired,
    /// Nobody approved send.
    GaveUp,
    /// Failed.
    Failed,
    /// Replied while paused.
    RepliedWhilePaused,
}

impl BotMessageStatusOutcome {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WaitingApproval => "waiting_approval",
            Self::Silent => "silent",
            Self::Expired => "expired",
            Self::GaveUp => "gave_up",
            Self::Failed => "failed",
            Self::RepliedWhilePaused => "replied_while_paused",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "waiting_approval" => Some(Self::WaitingApproval),
            "silent" => Some(Self::Silent),
            "expired" => Some(Self::Expired),
            "gave_up" => Some(Self::GaveUp),
            "failed" => Some(Self::Failed),
            "replied_while_paused" => Some(Self::RepliedWhilePaused),
            _ => None,
        }
    }
}

/// `BotMessageStatusEntryData`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotMessageStatusEntryData {
    /// Delivery id.
    pub delivery_id: String,
    /// Bot id.
    pub bot_id: String,
    /// Bot name.
    pub bot_name: String,
    /// Outcome.
    pub outcome: BotMessageStatusOutcome,
    /// Wait id.
    pub wait_id: Option<String>,
    /// Summary of the action.
    pub summary: Option<String>,
    /// Text.
    pub text: Option<String>,
}

/// `botMessageRowLabel`.
pub fn bot_message_row_label(kind: &str, name: &str) -> String {
    format!("{name} {}", if kind == "request" { "asked" } else { "replied" })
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

/// `botMessagingEnabled`: switches default on.
pub fn bot_messaging_enabled(settings: Option<&Value>) -> bool {
    settings.and_then(|value| value.get("botMessaging")).and_then(Value::as_bool) != Some(false)
}
