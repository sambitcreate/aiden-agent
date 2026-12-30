//! Who an input's words come from: checked before a Bot is opened, and saved with the input.

use aiden_bots::messages::shared::{
    BOT_CHAT_BRIDGE_REQUEST_PREFIX, BotMessageTurnKind, bot_message_turn_of, is_bot_message_request_id,
};
use aiden_bots::open_work::provenance::{
    BOT_CHAT_BRIDGE_INPUT_KEY, BOT_PEER_REQUEST_PREFIX, BOT_ROUTINE_REPAIR_INPUT_KEY,
};
use aiden_bots::peers::authority::{BotPeerDeliveryAuthority, inspect_bot_peer_input_origin};
use serde_json::{Value, json};

use super::{BotSendInput, BotSessionErrorReason, BotSessionFailure, Outcome};
use crate::bot_execution::BOT_EXECUTION_INPUT_KEY;
use crate::bot_input_entry::{
    BOT_MESSAGE_INPUT_KIND, BOT_PEER_INPUT_KIND, BOT_PERSON_INPUT_KIND, BOT_ROUTINE_INPUT_KIND,
    is_issued_bot_routine_input_origin,
};
use crate::bot_intro::BOT_INTRO_REQUEST_PREFIX;
use crate::durable_harness::USER_ENTRY_KIND;

/// Text an ordinary desktop chat sends a Bot with `aiden_bots`: that chat's words, not the person's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotChatBridgeInput {
    /// The desktop chat.
    pub chat_id: String,
}

/// **Fix with Aiden** on a failed routine: Aiden's own text around that routine's name and error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRoutineRepairInput {
    /// The routine.
    pub routine_id: String,
}

impl BotRoutineRepairInput {
    /// The request id one press sends with.
    pub fn request_id(&self, unique: &str) -> String {
        format!("fix-{}-{unique}", self.routine_id)
    }
}

fn refuse<T>(message: &str) -> Outcome<T> {
    Err(BotSessionFailure::with(BotSessionErrorReason::AccessChanged, message))
}

/// A message this process or an earlier one marked as not the person's own, from its durable id.
pub(super) fn is_quiet_request(request_id: &str) -> bool {
    let quiet = [BOT_PEER_REQUEST_PREFIX, "routine:", BOT_INTRO_REQUEST_PREFIX, BOT_CHAT_BRIDGE_REQUEST_PREFIX];
    quiet.iter().any(|prefix| request_id.starts_with(prefix)) || is_bot_message_request_id(Some(request_id))
}

/// Check every provenance claim of an input before the Bot is opened.
pub(super) fn check_provenance(bot_id: &str, input: &BotSendInput) -> Outcome<()> {
    let request_id = input.request_id.as_deref();
    if let Some(origin) = &input.routine_origin
        && (!is_issued_bot_routine_input_origin(origin)
            || origin.origin.bot_id != bot_id
            || request_id != Some(origin.origin.run_id.as_str())
            || input.hidden)
    {
        return refuse("The routine input origin could not be verified.");
    }
    // A routine's own conversation takes that routine's prompts, not another's.
    if let (Some(routine), Some(origin)) = (&input.routine_id, &input.routine_origin)
        && *routine != origin.origin.routine_id
    {
        return refuse("The routine harness target does not match origin.");
    }
    // These kinds are provenance the transcript is trusted for; only the typed fields may claim them.
    if input.entry_kind.as_deref().is_some_and(|kind| kind != BOT_PERSON_INPUT_KIND) {
        return refuse("The input origin could not be verified.");
    }
    check_chat_bridge(input)?;
    check_routine_repair(input)?;
    let Some(message) = &input.bot_message else {
        return if is_bot_message_request_id(request_id) {
            refuse("Bot message provenance does not match the request.")
        } else {
            Ok(())
        };
    };
    if input.routine_origin.is_some() || input.peer_origin.is_some() {
        return refuse("Bot messages cannot carry routine or peer provenance.");
    }
    if input.routine_label.is_some() || input.hidden {
        return refuse("Bot messages cannot be labelled or hidden.");
    }
    let matches = match bot_message_turn_of(request_id) {
        BotMessageTurnKind::Message { from_bot_id, delivery_id, .. } => {
            message.kind == "request" && delivery_id == message.delivery_id && from_bot_id == message.bot_id
        }
        BotMessageTurnKind::Reply { delivery_id } => message.kind == "reply" && delivery_id == message.delivery_id,
        _ => false,
    };
    if matches { Ok(()) } else { refuse("Bot message provenance does not match the request.") }
}

/// A `chat-bridge:` id and the typed origin only come together, so bridged text is always marked.
fn check_chat_bridge(input: &BotSendInput) -> Outcome<()> {
    let named = input.request_id.as_deref().and_then(|id| id.strip_prefix(BOT_CHAT_BRIDGE_REQUEST_PREFIX));
    let proven = match (&input.chat_bridge, named) {
        (None, None) => true,
        (Some(bridge), Some(rest)) => {
            let own_id = rest.strip_prefix(bridge.chat_id.as_str()).is_some_and(|rest| rest.starts_with(':'));
            own_id
                && !bridge.chat_id.is_empty()
                && !input.hidden
                && input.routine_origin.is_none()
                && input.routine_label.is_none()
                && input.bot_message.is_none()
                && input.peer_origin.is_none()
        }
        _ => false,
    };
    if proven { Ok(()) } else { refuse("The desktop chat this message came from could not be verified.") }
}

/// A repair request comes with its own id and nobody else's provenance.
fn check_routine_repair(input: &BotSendInput) -> Outcome<()> {
    let Some(repair) = &input.routine_repair else { return Ok(()) };
    let proven = !repair.routine_id.is_empty()
        && input.request_id.as_deref().is_some_and(|id| id.starts_with(&repair.request_id("")))
        && !input.hidden
        && input.routine_origin.is_none()
        && input.routine_label.is_none()
        && input.bot_message.is_none()
        && input.peer_origin.is_none()
        && input.chat_bridge.is_none();
    if proven { Ok(()) } else { refuse("The routine this request is about could not be verified.") }
}

/// The live proof behind a paired Bot's input. A `peer:` id without one is refused: it would be saved
/// as the person's own words.
pub(super) fn verified_peer(
    bot_id: &str,
    input: &BotSendInput,
    has_execution: bool,
) -> Outcome<Option<BotPeerDeliveryAuthority>> {
    const UNVERIFIED: &str = "The peer input origin could not be verified.";
    let request_id = input.request_id.as_deref();
    let Some(origin) = &input.peer_origin else {
        let claims_peer = request_id.is_some_and(|id| id.starts_with(BOT_PEER_REQUEST_PREFIX));
        return if claims_peer { refuse(UNVERIFIED) } else { Ok(None) };
    };
    let peer = inspect_bot_peer_input_origin(origin).or_else(|_| refuse(UNVERIFIED))?;
    if peer.bot_id != bot_id
        || request_id != Some(peer.request_id.as_str())
        || input.hidden
        || input.routine_origin.is_some()
        || input.routine_label.is_some()
        || input.when_busy.as_deref() == Some("steer")
        || !has_execution
    {
        return refuse(UNVERIFIED);
    }
    Ok(Some(peer))
}

/// The transcript entry an input is placed as. A plain message keeps the runtime's own kind.
pub(super) fn input_entry(
    input: &BotSendInput,
    peer: Option<&BotPeerDeliveryAuthority>,
    execution_claim_id: Option<&str>,
) -> Outcome<(&'static str, Value)> {
    let has_execution = execution_claim_id.is_some();
    let mut data = match &input.bot_message {
        Some(message) => serde_json::to_value(message).map_err(BotSessionFailure::plain)?,
        None => input.entry_data.clone().unwrap_or_else(|| json!({})),
    };
    let kind = if input.bot_message.is_some() {
        BOT_MESSAGE_INPUT_KIND
    } else if peer.is_some() {
        BOT_PEER_INPUT_KIND
    } else if input.routine_origin.is_some() || input.routine_label.is_some() {
        BOT_ROUTINE_INPUT_KIND
    } else if input.entry_kind.as_deref() == Some(BOT_PERSON_INPUT_KIND)
        || input.entry_data.is_some()
        || input.chat_bridge.is_some()
        || input.routine_repair.is_some()
        || has_execution
    {
        BOT_PERSON_INPUT_KIND
    } else {
        // A plain person message keeps the runtime's own `pi.user` entry kind.
        USER_ENTRY_KIND
    };
    if let Some(data) = data.as_object_mut() {
        if let Some(claim_id) = execution_claim_id {
            data.insert(BOT_EXECUTION_INPUT_KEY.to_owned(), json!(claim_id));
        }
        if let Some(bridge) = &input.chat_bridge {
            // The Electron app has no kind for this, so the entry keeps one it shows and says so here.
            data.insert(BOT_CHAT_BRIDGE_INPUT_KEY.to_owned(), json!({ "chatId": bridge.chat_id }));
        }
        if let Some(repair) = &input.routine_repair {
            data.insert(BOT_ROUTINE_REPAIR_INPUT_KEY.to_owned(), json!({ "routineId": repair.routine_id }));
        }
        if let Some(peer) = peer {
            let origin = serde_json::to_value(&peer.origin).map_err(BotSessionFailure::plain)?;
            data.insert("peerOrigin".to_owned(), origin);
            data.insert("peerRequestId".to_owned(), json!(peer.request_id));
            data.insert(
                "peer".to_owned(),
                json!({
                    "exchangeId": peer.binding.exchange_id,
                    "direction": "received",
                    "peerBotId": peer.binding.sender_bot_id,
                    "peerName": peer.peer_name,
                    "messageKind": if peer.binding.kind == "return" { "result" } else { peer.binding.kind.as_str() },
                }),
            );
        } else if let Some(origin) = &input.routine_origin {
            let origin = serde_json::to_value(&origin.origin).map_err(BotSessionFailure::plain)?;
            data.insert("routineOrigin".to_owned(), origin);
        } else if !has_execution && let Some(request_id) = &input.request_id {
            data.entry("requestId").or_insert_with(|| json!(request_id));
        }
    }
    Ok((kind, data))
}
