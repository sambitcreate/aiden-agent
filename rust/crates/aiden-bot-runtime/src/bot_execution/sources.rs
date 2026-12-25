//! The claim a turn runs under, read from the inputs it serves (`resolveSources`).

use aiden_bots::peers::authority::{BotPeerExecutionBinding, parse_bot_peer_input_origin};
use aiden_bots::routine_models::BotExecutionClaim;
use serde_json::{Map, Value};

use super::{BOT_EXECUTION_INPUT_KEY, BotExecutionPort};
use crate::bot_input_entry::BOT_PEER_INPUT_KIND;
use crate::durable_harness::{DurableConversation, EntryRecord, SubmissionRecord};

/// Check every input against the claim it was sent with, before a model or a tool runs for it.
///
/// A turn can start before whoever sent the input has written its submission id down, so an id that is
/// still missing is recorded here. Recording the same id again changes nothing.
pub async fn resolve_bot_execution_sources(
    port: &dyn BotExecutionPort,
    bot_id: &str,
    conversation: &DurableConversation,
    inputs: &[u64],
) -> Result<BotExecutionClaim, String> {
    if inputs.len() > 64 {
        return Err(NO_BINDING.to_owned());
    }
    let mut chosen: Option<BotExecutionClaim> = None;
    let mut mixed = false;
    for id in inputs {
        let input = conversation.submission_by_id(*id).map_err(|error| error.to_string())?;
        let (input, request_id, entry_id) = placed(input, conversation).ok_or(NOT_PLACED)?;
        let entry = conversation.entry_by_id(entry_id).map_err(|error| error.to_string())?;
        let (entry, data, claim_id) = entry.as_ref().and_then(chosen_execution).ok_or(NO_CHOICE)?;
        let mut claim = port
            .get_claim(bot_id.to_owned(), claim_id.to_owned(), request_id.clone())
            .await
            .map_err(|error| error.message)?;
        let submission_id = input.id.to_string();
        if claim.submission_id.as_ref().is_some_and(|recorded| *recorded != submission_id) {
            return Err("The source input differs from its protected submission receipt.".to_owned());
        }
        match &claim.peer {
            Some(peer) if !is_peer_delivery(entry, data, &request_id, peer) => {
                return Err("The peer input lost its exact typed host provenance.".to_owned());
            }
            None if entry.kind == BOT_PEER_INPUT_KIND || data.contains_key("peerOrigin") => {
                return Err("This peer input has no protected delegation authority.".to_owned());
            }
            _ => {}
        }
        if claim.submission_id.is_none() {
            port.record_submission(bot_id.to_owned(), claim.id.clone(), submission_id.clone()).await?;
            claim.submission_id = Some(submission_id);
        }
        match &chosen {
            Some(first) => mixed |= first.id != claim.id,
            None => chosen = Some(claim),
        }
    }
    if mixed {
        return Err("Inputs with distinct execution bindings cannot share a model request.".to_owned());
    }
    chosen.ok_or_else(|| NO_BINDING.to_owned())
}

const NO_BINDING: &str = "This execution has no admitted input binding.";
const NOT_PLACED: &str = "The execution source does not match its placed input.";
const NO_CHOICE: &str = "This input's execution choice is missing. Send it again after reviewing its model.";

/// An input of this conversation that has its place in the transcript, with its request and entry.
fn placed(
    input: Option<SubmissionRecord>,
    conversation: &DurableConversation,
) -> Option<(SubmissionRecord, String, u64)> {
    let input = input
        .filter(|row| row.sub_type == "input" && row.conversation_id == conversation.id() && row.status != "queued")?;
    let request_id = input.request_id.clone().filter(|id| !id.is_empty())?;
    let entry = input.entry?;
    Some((input, request_id, entry))
}

fn chosen_execution(entry: &EntryRecord) -> Option<(&EntryRecord, &Map<String, Value>, &str)> {
    let data = entry.data.as_ref()?.as_object()?;
    Some((entry, data, data.get(BOT_EXECUTION_INPUT_KEY)?.as_str()?))
}

fn is_peer_delivery(
    entry: &EntryRecord,
    data: &Map<String, Value>,
    request_id: &str,
    peer: &BotPeerExecutionBinding,
) -> bool {
    entry.kind == BOT_PEER_INPUT_KIND
        && data.get("peerRequestId").and_then(Value::as_str) == Some(request_id)
        && data.get("peerOrigin").and_then(parse_bot_peer_input_origin).is_some_and(|origin| {
            origin.exchange_id == peer.exchange_id && origin.delivery_id == peer.delivery_id && origin.kind == peer.kind
        })
}
