//! Interrupted reply detection and Resume (`main/services/interrupted-reply.ts`).

use aiden_agent_runtime::effects::{EffectStore, OperationState};

/// The visible follow-up message sent when the person clicks Resume on an interrupted reply.
pub const RESUME_TURN: &str = "Continue where you left off.";

/// Returns `true` when `chat_id`'s latest foreground run in `effects` ended as `interrupted`
/// (cut short by a quit or crash, never by Stop or normal completion).
pub fn is_chat_reply_interrupted(effects: &EffectStore, chat_id: &str) -> bool {
    let Ok(db) = effects.database() else {
        return false;
    };
    let mut latest: Option<&aiden_agent_runtime::effects::Operation> = None;
    for op in &db.operations {
        if op.chat_id != chat_id || op.lane != aiden_agent_runtime::effects::Lane::Foreground {
            continue;
        }
        if latest.is_none_or(|prev| op.started_at >= prev.started_at) {
            latest = Some(op);
        }
    }
    latest.is_some_and(|op| op.state == OperationState::Interrupted)
}
