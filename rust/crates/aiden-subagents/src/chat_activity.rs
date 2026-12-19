//! `parseChatActivitySnapshot` (`renderer/shared/chat-activity.ts`): the privacy boundary for
//! chat ids that reach a window or another device.

use std::collections::HashSet;

use aiden_json::Value;
use aiden_shared::chat_activity::ChatActivitySnapshot;
use aiden_worktrees::is_draft_chat_id;

use crate::safe_text::is_safe_subagent_identifier;

/// A filtered, unlisted UUID can belong to a Bot outside the regular chat index; it is left out.
fn activity_ids(value: &Value, known: Option<&HashSet<String>>) -> Option<Vec<String>> {
    let mut ids: Vec<String> = Vec::new();
    for id in value.as_array()? {
        let id = id.as_str()?;
        let is_uuid = is_draft_chat_id(id);
        let listed = is_uuid && known.is_some_and(|known| known.contains(id));
        if listed || is_safe_subagent_identifier(id) {
            if !ids.iter().any(|kept| kept == id) {
                ids.push(id.to_owned());
            }
        } else if known.is_none() || !is_uuid {
            return None;
        }
    }
    Some(ids)
}

/// `parseChatActivitySnapshot`: the whole snapshot or nothing.
#[must_use]
pub fn parse_chat_activity_snapshot(
    value: &Value,
    known_chat_ids: Option<&HashSet<String>>,
) -> Option<ChatActivitySnapshot> {
    let candidate = value.as_object()?;
    let revision = candidate
        .get("revision")
        .and_then(Value::as_f64)
        .filter(|revision| aiden_shared::js::is_safe_integer(*revision) && *revision >= 0.0)?;
    let optional = |key: &str| candidate.get(key).map_or(Some(Vec::new()), |ids| activity_ids(ids, known_chat_ids));
    Some(ChatActivitySnapshot {
        revision: revision as u64,
        active_chat_ids: activity_ids(candidate.get("activeChatIds")?, known_chat_ids)?,
        background_subagent_chat_ids: optional("backgroundSubagentChatIds")?,
        approval_chat_ids: optional("approvalChatIds")?,
        input_chat_ids: optional("inputChatIds")?,
    })
}
