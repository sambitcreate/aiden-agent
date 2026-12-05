//! The model's view of a saved chat: the one projection the desktop and `aiden serve` both use
//! to seed a session journal from `chats/<id>.json`.
//!
//! Ports `isHookBlockedPrompt` / `withoutHookBlockedPrompts` (main/services/hook-blocked-prompt.ts)
//! and the text part of `chatMessageToPiMessage` (main/services/generation-messages.ts): a prompt a
//! UserPromptSubmit hook blocked stays in the visible transcript but never reaches a model, and an
//! assistant reply that only displayed images is described to the model in words.

use aiden_agent_core::AgentMessage;
use aiden_json::{Object, Value};

/// Whether an attachment id is a visual snapshot's (`visual-snapshot_` and 64 lowercase hex
/// digits, renderer/shared/visual-snapshots.ts), which never counts as a displayed image.
fn is_visual_snapshot_id(id: &str) -> bool {
    id.strip_prefix("visual-snapshot_")
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

/// True when a hook blocked this user message (`parseHookBlockedPrompt`: an object whose
/// `reason` is a string), so it must never reach a model.
pub fn is_hook_blocked_prompt(message: &Object) -> bool {
    message.get("role").and_then(Value::as_str) == Some("user")
        && message
            .get("hookBlocked")
            .and_then(Value::as_object)
            .is_some_and(|mark| mark.get("reason").and_then(Value::as_str).is_some())
}

/// The text an assistant reply contributes to the model's history: its content, or
/// `[Assistant displayed N inline image(s).]` when it has no text and displayed images.
pub fn assistant_history_text(message: &Object) -> String {
    let content = message.get("content").and_then(Value::as_str).unwrap_or_default();
    if !content.trim().is_empty() {
        return content.to_owned();
    }
    let images = message
        .get("attachments")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_object)
                .filter(|a| a.get("kind").and_then(Value::as_str) == Some("image"))
                .filter(|a| !a.get("id").and_then(Value::as_str).is_some_and(is_visual_snapshot_id))
                .count()
        })
        .unwrap_or(0);
    if images == 0 {
        return content.to_owned();
    }
    format!("[Assistant displayed {images} inline image{}.]", if images == 1 { "" } else { "s" })
}

/// One saved message as the journal holds it: user text, or a settled assistant reply.
pub fn seed_message(role: &str, text: &str, at: f64) -> Option<AgentMessage> {
    match role {
        "user" => Some(AgentMessage::User(aiden_pi_ai::UserMessage {
            content: aiden_pi_ai::MessageContent::Text(text.to_owned()),
            timestamp: at,
        })),
        "assistant" => {
            let mut message = aiden_pi_ai::AssistantMessage::pending(&aiden_agent_core::unknown_model(), at);
            message.content = vec![aiden_pi_ai::Content::text(text)];
            message.stop_reason = aiden_pi_ai::StopReason::Stop;
            Some(AgentMessage::Assistant(message))
        }
        _ => None,
    }
}

/// The journal seed for saved `messages`, oldest first: hook-blocked prompts are dropped and
/// image-only replies are described.
pub fn history_seed<'a>(messages: impl IntoIterator<Item = &'a Value>) -> Vec<AgentMessage> {
    messages
        .into_iter()
        .filter_map(Value::as_object)
        .filter(|m| !is_hook_blocked_prompt(m))
        .filter_map(|m| {
            let role = m.get("role").and_then(Value::as_str)?;
            let at = m.get("createdAt").and_then(Value::as_f64).unwrap_or_default();
            let text = if role == "assistant" {
                assistant_history_text(m)
            } else {
                m.get("content").and_then(Value::as_str).unwrap_or_default().to_owned()
            };
            seed_message(role, &text, at)
        })
        .collect()
}
