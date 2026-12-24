//! Peer-message source provenance resolver (`main/services/bot-peers/source.ts`).

use aiden_bots::peers::authority::{BotPeerRootBudget, parse_bot_peer_input_origin};
use aiden_bots::routine_models::BotExecutionClaim;

use crate::bot_input_entry::{
    BOT_PEER_INPUT_KIND, BOT_PERSON_INPUT_KIND, BOT_ROUTINE_INPUT_KIND, parse_bot_routine_input_origin,
};
use crate::durable_harness::{EntryRecord, SubmissionRecord};

/// Verified source facts for an inter-Bot peer request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPeerSourceFacts {
    pub bot_id: String,
    pub bot_incarnation: String,
    pub claim_id: String,
    pub request_id: String,
    pub scope_id: String,
    pub task_id: String,
    pub call_id: String,
    pub submission_id: String,
    pub entry_id: String,
    pub root: BotPeerRootBudget,
    pub quiet: bool,
}

fn is_non_delegatable_request_id(request_id: &str) -> bool {
    request_id.starts_with("intro:")
        || request_id.starts_with("routine:")
        || request_id.starts_with("wake:")
        || request_id.starts_with("peer:")
        || request_id.starts_with("memory:")
        || request_id.starts_with(aiden_bots::messages::shared::BOT_CHAT_BRIDGE_REQUEST_PREFIX)
}

/// Verify actual task/input provenance for a Bot peer request (never trusting request names
/// or caller-supplied Bot IDs).
pub fn resolve_bot_peer_source(
    bot_id: &str,
    claim: &BotExecutionClaim,
    task_id: &str,
    scope_id: &str,
    call_id: &str,
    run_request_ids: &[Option<String>],
    submission: Option<&SubmissionRecord>,
    entries: &[EntryRecord],
    routine_quiet: bool,
) -> Result<BotPeerSourceFacts, String> {
    if scope_id.is_empty() || claim.submission_id.is_none() {
        return Err("Bot messaging requires one current host-bound input.".to_owned());
    }
    if run_request_ids.len() != 1 || run_request_ids[0].as_deref() != Some(claim.request_id.as_str()) {
        return Err("This peer request has mixed or stale source inputs.".to_owned());
    }
    let Some(record) = submission else {
        return Err("Bot messaging needs an actual accepted task input.".to_owned());
    };
    let entry = record.entry.and_then(|eid| entries.iter().find(|e| e.id == eid));
    let hidden = entries.iter().any(|row| {
        row.kind == "aiden.bot-notice"
            && row.data.as_ref().and_then(|d| d.get("notice")).and_then(|v| v.as_str()) == Some("hidden_input")
            && row.data.as_ref().and_then(|d| d.get("requestId")).and_then(|v| v.as_str())
                == Some(claim.request_id.as_str())
    });
    let Some(entry) = entry else {
        return Err("Bot messaging needs an actual accepted task input.".to_owned());
    };
    let is_user_role = entry.model.first().and_then(|m| m.get("role")).and_then(|v| v.as_str()) == Some("user");
    if record.sub_type != "input"
        || record.status != "placed"
        || Some(record.id.to_string()).as_deref() != claim.submission_id.as_deref()
        || !is_user_role
        || hidden
    {
        return Err("Bot messaging needs an actual accepted task input.".to_owned());
    }

    if let Some(ref peer) = claim.peer {
        let data = entry.data.as_ref();
        let peer_req = data.and_then(|d| d.get("peerRequestId")).and_then(|v| v.as_str());
        let origin = data.and_then(|d| d.get("peerOrigin")).and_then(parse_bot_peer_input_origin);
        let Some(origin) = origin else {
            return Err("The peer source has no exact protected delivery.".to_owned());
        };
        if entry.kind != BOT_PEER_INPUT_KIND
            || peer_req != Some(claim.request_id.as_str())
            || origin.exchange_id != peer.exchange_id
            || origin.delivery_id != peer.delivery_id
            || origin.kind != peer.kind
        {
            return Err("The peer source has no exact protected delivery.".to_owned());
        }
    } else if let Some(ref routine_id) = claim.routine_id {
        let origin = entry.data.as_ref().and_then(|d| d.get("routineOrigin")).and_then(parse_bot_routine_input_origin);
        let Some(origin) = origin else {
            return Err("This routine has no accepted task provenance.".to_owned());
        };
        if entry.kind != BOT_ROUTINE_INPUT_KIND
            || origin.bot_id != bot_id
            || origin.routine_id != *routine_id
            || origin.run_id != claim.request_id
        {
            return Err("This routine has no accepted task provenance.".to_owned());
        }
    } else if (entry.kind != BOT_PERSON_INPUT_KIND && entry.kind != "pi.user")
        || is_non_delegatable_request_id(&claim.request_id)
    {
        return Err("Self-generated, hidden and informational inputs cannot delegate tasks.".to_owned());
    }

    let quiet =
        claim.delivery_quiet.unwrap_or(false) || (claim.routine_id.is_some() && claim.peer.is_none() && routine_quiet);
    Ok(BotPeerSourceFacts {
        bot_id: bot_id.to_owned(),
        bot_incarnation: claim.bot_incarnation.clone(),
        claim_id: claim.id.clone(),
        request_id: claim.request_id.clone(),
        scope_id: scope_id.to_owned(),
        task_id: task_id.to_owned(),
        call_id: call_id.to_owned(),
        submission_id: record.id.to_string(),
        entry_id: entry.id.to_string(),
        root: claim.root.clone(),
        quiet,
    })
}
