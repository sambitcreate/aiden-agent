//! `main/handlers/app-proposals-core.ts`: a card is read and answered only from the ordinary chat
//! that shows it, in the workspace it was made for.

use aiden_json::{Object, Value};

use crate::kinds::{ProposalView, parse_proposal_refs};

/// A chat stored without a workspace belongs to this one.
pub const DEFAULT_WORKSPACE_ID: &str = "default";

/// `persistedChatWorkspaceId`.
pub fn persisted_workspace_id(workspace_id: Option<&str>) -> &str {
    workspace_id.unwrap_or(DEFAULT_WORKSPACE_ID)
}

/// Whether `chat` is a Bot's (TS `chat.botId`, so an empty or null one is not). Its messages show no cards.
pub fn belongs_to_bot(chat: &Object) -> bool {
    match chat.get("botId") {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::String(id)) => !id.is_empty(),
        Some(_) => true,
    }
}

/// Whether `message` shows the card.
pub fn message_references_proposal(message: &Value, proposal_id: &str) -> bool {
    message
        .get("appProposals")
        .and_then(parse_proposal_refs)
        .is_some_and(|refs| refs.iter().any(|reference| reference.id == proposal_id))
}

/// `assertOwnedProposal`: `chat` is the stored chat `chat_id` names. Answers its workspace.
pub fn owned_proposal(
    proposal: Option<&ProposalView>,
    proposal_id: &str,
    chat_id: &str,
    chat: Option<&Object>,
) -> Result<Option<String>, String> {
    if proposal.is_some_and(|proposal| proposal.chat_id != chat_id) {
        return Err("This proposal does not belong to the active chat.".to_owned());
    }
    let text = |chat: &Object, name: &str| chat.get(name).and_then(Value::as_str).map(str::to_owned);
    let chat = chat.filter(|chat| !belongs_to_bot(chat)).ok_or("This proposal is unavailable.")?;
    let messages = chat.get("messages").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    if !messages.iter().any(|message| message_references_proposal(message, proposal_id)) {
        return Err("This proposal does not belong to the active chat.".to_owned());
    }
    let workspace = text(chat, "workspaceId");
    if proposal.is_some_and(|proposal| {
        persisted_workspace_id(proposal.workspace_id.as_deref()) != persisted_workspace_id(workspace.as_deref())
    }) {
        return Err("This chat's workspace changed. Ask for a fresh proposal.".to_owned());
    }
    Ok(workspace)
}
