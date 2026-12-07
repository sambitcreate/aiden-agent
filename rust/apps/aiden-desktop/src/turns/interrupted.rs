//! Interrupted reply detection and Resume (`main/services/interrupted-reply.ts`).

use aiden_agent_runtime::effects::EffectStore;
use aiden_chat_orchestration::interrupted_wait::InterruptedWait;
use aiden_chat_orchestration::pending_attention::InterruptedRunSource;

use crate::app::App;

/// The visible follow-up message sent when the person clicks Resume on an interrupted reply.
pub const RESUME_TURN: &str = "Continue where you left off.";

/// Returns `true` when `chat_id`'s latest foreground run in `effects` ended as `interrupted`
/// (cut short by a quit or crash, never by Stop or normal completion).
pub fn is_chat_reply_interrupted(effects: &EffectStore, chat_id: &str) -> bool {
    aiden_agent_runtime::interrupted::chat_reply_interrupted(effects, chat_id)
}

/// `chats:interruptedWaits`: the cards the chat's cut-short reply was waiting on, questions
/// first. The Resume card offers each again; the Inbox's Interrupted row names the oldest.
/// Empty unless the chat's latest foreground run was interrupted, so a resumed chat stops
/// offering its old waits.
pub fn saved_waits_for_chat(app: &App, chat_id: &str) -> Vec<InterruptedWait> {
    let Some(run) = aiden_agent_runtime::interrupted::latest_interrupted_run(&app.services.effects, chat_id) else {
        return Vec::new();
    };
    app.services.interrupted_waits.for_run(chat_id, run.started_at)
}

/// The effect store as [`InterruptedRunSource`] (`piRuntimeEffectStore`, read for the Inbox).
pub struct EffectRunSource<'a>(pub &'a EffectStore);

impl InterruptedRunSource for EffectRunSource<'_> {
    fn initialize(&self) -> Result<(), String> {
        self.0.initialize().map_err(|error| error.to_string())
    }

    fn latest_interrupted_run_started_at(&self, chat_id: &str) -> Result<Option<f64>, String> {
        Ok(aiden_agent_runtime::interrupted::latest_interrupted_run(self.0, chat_id).map(|run| run.started_at))
    }
}
