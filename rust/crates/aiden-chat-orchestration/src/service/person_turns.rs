//! What a person's Stop and a person's own message mean for a chat's background work.
//!
//! Every surface (the window, a paired phone, `aiden serve`'s API) stops and starts a run through
//! the service, so the host hears about both from here (`quietChat`, `leadChatStopped`,
//! `resumeChat`, `leadChatResumed`, `personTookOverStartedChat` in `llm-client.ts`).

use std::sync::Arc;

use aiden_extensions::chat_turn_tool_policy::person_wrote_chat_turn;
use aiden_generation_core::contracts::StartTurnParams;

use super::{GenerationService, lock};
use crate::unattended_turn::UnattendedTurn;

/// The host's side of a person's Stop and of a turn the person wrote. Called without the
/// service's locks, on its command loop: neither may block.
pub trait PersonTurnHook: Send + Sync {
    /// A person's first Stop ended the chat's run.
    fn stopped(&self, chat_id: &str);
    /// A turn the person wrote was admitted in the chat.
    fn wrote_turn(&self, chat_id: &str);
}

impl GenerationService {
    /// Registers the host's [`PersonTurnHook`].
    pub fn with_person_turns(self, hook: Arc<dyn PersonTurnHook>) -> Self {
        *lock(&self.0.person_turns) = Some(hook);
        self
    }

    pub(super) fn person_stopped(&self, chat_id: &str) {
        let hook = lock(&self.0.person_turns).clone();
        if let Some(hook) = hook {
            hook.stopped(chat_id);
        }
    }

    /// `personWroteChatTurn(options.usageSource, turnAudience)`: a scheduled run, a goal's round, a
    /// lead chat's message and an unattended follow-up are not the person.
    pub(super) fn person_wrote_turn(&self, params: &StartTurnParams) {
        let turn = UnattendedTurn::of(&params.extra);
        if !person_wrote_chat_turn(turn.usage_source.as_deref(), &turn.audience()) {
            return;
        }
        let hook = lock(&self.0.person_turns).clone();
        if let Some(hook) = hook {
            hook.wrote_turn(&params.chat_id);
        }
    }
}
