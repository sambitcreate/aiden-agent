//! `renderer/shared/chat-activity.ts` and `renderer/lib/chat-activity.ts`: which chats work or
//! wait on the person, and the sidebar row state that follows.

use std::collections::HashSet;

use crate::chat_row_state::{ChatRowState, ChatRowStateSignals, chat_row_state};

/// `ChatActivitySnapshot`. An empty list is what the wire shape omits.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChatActivitySnapshot {
    /// Grows with every visible change.
    pub revision: u64,
    /// Chats with a running turn.
    pub active_chat_ids: Vec<String>,
    /// Chats with active background subagents while the main turn may be idle.
    pub background_subagent_chat_ids: Vec<String>,
    /// Chats with a tool approval waiting on the person.
    pub approval_chat_ids: Vec<String>,
    /// Chats with a question waiting on the person.
    pub input_chat_ids: Vec<String>,
}

/// `ChatActivityState`; `default()` is `EMPTY_CHAT_ACTIVITY_STATE`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChatActivityState {
    /// The snapshot this came from.
    pub revision: u64,
    /// Chats with a running turn.
    pub active_chat_ids: HashSet<String>,
    /// Chats with active background subagents.
    pub background_subagent_chat_ids: HashSet<String>,
    /// Chats waiting on an approval.
    pub approval_chat_ids: HashSet<String>,
    /// Chats waiting on an answer.
    pub input_chat_ids: HashSet<String>,
}

/// `applyChatActivitySnapshot`: takes `snapshot` unless it is older than what is shown. Returns
/// whether it was taken.
pub fn apply_chat_activity_snapshot(current: &mut ChatActivityState, snapshot: ChatActivitySnapshot) -> bool {
    if snapshot.revision < current.revision {
        return false;
    }
    *current = ChatActivityState {
        revision: snapshot.revision,
        active_chat_ids: snapshot.active_chat_ids.into_iter().collect(),
        background_subagent_chat_ids: snapshot.background_subagent_chat_ids.into_iter().collect(),
        approval_chat_ids: snapshot.approval_chat_ids.into_iter().collect(),
        input_chat_ids: snapshot.input_chat_ids.into_iter().collect(),
    };
    true
}

/// `chatRowStateFor`. `locally_busy` covers the open chat before its activity arrives.
#[must_use]
pub fn chat_row_state_for(state: &ChatActivityState, chat_id: &str, locally_busy: bool) -> ChatRowState {
    chat_row_state(ChatRowStateSignals {
        active: locally_busy
            || state.active_chat_ids.contains(chat_id)
            || state.background_subagent_chat_ids.contains(chat_id),
        needs_approval: state.approval_chat_ids.contains(chat_id),
        needs_input: state.input_chat_ids.contains(chat_id),
    })
}
