//! `main/services/chat-workspace-authority.ts`: what a chat's saved record decides about its turns.
//! A request's own workspace or mode is only a stale-request guard; it never selects a different
//! capability root.

use aiden_json::Value;

use crate::thinking_reconcile::{DEFAULT_CHAT_WORKSPACE_ID, persisted_chat_workspace_id};

const ASSISTANT_WORKSPACE_ID: &str = "assistant";
const ASSISTANT_MODE: &str = "assistant";

/// `authoritativeChatWorkspaceId`: the workspace saved on the chat; a request naming another one
/// is refused.
pub fn authoritative_chat_workspace_id<'a>(
    persisted: Option<&'a str>,
    requested: Option<&str>,
) -> Result<&'a str, &'static str> {
    let authoritative = persisted_chat_workspace_id(persisted);
    if requested.unwrap_or(DEFAULT_CHAT_WORKSPACE_ID) == authoritative {
        Ok(authoritative)
    } else {
        Err("This chat belongs to a different workspace.")
    }
}

/// `authoritativeChatGenerationMode`: attended Assistant authority comes from the saved chat. The
/// scheduler's background modes stay explicit: their capability profile is made by the host.
pub fn authoritative_chat_generation_mode<'a>(
    persisted_workspace_id: Option<&str>,
    requested: Option<&'a str>,
) -> Result<Option<&'a str>, &'static str> {
    if matches!(requested, Some("assistant-unattended" | "assistant-automation")) {
        return Ok(requested);
    }
    if persisted_chat_workspace_id(persisted_workspace_id) == ASSISTANT_WORKSPACE_ID {
        return Ok(Some(ASSISTANT_MODE));
    }
    if requested == Some(ASSISTANT_MODE) {
        return Err("This chat is not an Aiden Assistant chat.");
    }
    Ok(None)
}

/// `persistedChatReferencesSubagentRun`: historical child state is visible only through its exact
/// persisted assistant-message reference.
pub fn persisted_chat_references_subagent_run(messages: &[Value], run_id: &str, generation_id: &str) -> bool {
    messages.iter().any(|message| {
        let Some(subagents) = message.get("subagents") else { return false };
        message.get("role").and_then(Value::as_str) == Some(ASSISTANT_MODE)
            && subagents.get("version").and_then(Value::as_f64) == Some(1.0)
            && subagents.get("generationId").and_then(Value::as_str) == Some(generation_id)
            && subagents
                .get("runIds")
                .and_then(Value::as_array)
                .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(run_id)))
    })
}
