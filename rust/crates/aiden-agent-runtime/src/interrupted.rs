//! `main/services/interrupted-reply.ts`'s run half: a chat whose last reply was still running
//! when Aiden quit or crashed. The runtime records every foreground run as an operation; a crash
//! leaves it running (the next launch marks it interrupted), and a quit finishes it as
//! interrupted. Stop, a finished reply or a new message records a later operation, so the chat
//! stops offering Resume.

use crate::effects::{EffectStore, Lane, Operation, OperationState};

/// `latestInterruptedRun(store, chatId)`: the chat's latest foreground run, when a quit or crash
/// cut it short.
pub fn latest_interrupted_run(store: &EffectStore, chat_id: &str) -> Option<Operation> {
    let database = store.database().ok()?;
    let mut latest: Option<&Operation> = None;
    for operation in &database.operations {
        // Subagent runs record their own operations under the parent chat.
        if operation.chat_id != chat_id || operation.lane != Lane::Foreground {
            continue;
        }
        if latest.is_none_or(|previous| operation.started_at >= previous.started_at) {
            latest = Some(operation);
        }
    }
    latest.filter(|operation| operation.state == OperationState::Interrupted).cloned()
}

/// `chatReplyInterrupted(store, chatId)`.
pub fn chat_reply_interrupted(store: &EffectStore, chat_id: &str) -> bool {
    latest_interrupted_run(store, chat_id).is_some()
}
