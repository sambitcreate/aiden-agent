//! `main/services/interrupted-reply.ts`'s run half: a chat whose last reply was still running
//! when Aiden quit or crashed. The runtime records every foreground run as an operation; a crash
//! leaves it running (the next launch marks it interrupted), and a quit finishes it as
//! interrupted. Stop, a finished reply or a new message records a later operation, so the chat
//! stops offering Resume.

use crate::effects::{EffectStore, Lane, Operation, OperationState};

/// `latestInterruptedRun(store, chatId)`: the chat's latest foreground run, when a quit or crash
/// cut it short, in this app or in the Electron one.
pub fn latest_interrupted_run(store: &EffectStore, chat_id: &str) -> Option<Operation> {
    // Subagent runs record their own operations under the parent chat.
    let runs = store.operations_by_chat(chat_id).ok()?.into_iter().filter(|run| run.lane == Lane::Foreground);
    runs.max_by(|left, right| left.started_at.total_cmp(&right.started_at))
        .filter(|run| run.state == OperationState::Interrupted)
}

/// `chatReplyInterrupted(store, chatId)`.
pub fn chat_reply_interrupted(store: &EffectStore, chat_id: &str) -> bool {
    latest_interrupted_run(store, chat_id).is_some()
}
