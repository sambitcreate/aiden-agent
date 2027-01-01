//! The `SubagentStop` hooks of the chats whose own turns run hooks (llm-client.ts:3280-3315).

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use aiden_hooks::{SubagentStop, SurfaceHooks, observe_subagent_stop};
use aiden_subagents::supervisor::{SupervisorStopHookEvent, SupervisorStopHooks};

/// The hooks that hear about each chat's helpers, as its current turn set them.
#[derive(Default)]
pub(crate) struct ChatStopHooks(Mutex<HashMap<String, SurfaceHooks>>);

impl ChatStopHooks {
    /// The turn of `chat_id` now starting tells `hooks`, or nobody.
    pub(crate) fn set(&self, chat_id: &str, hooks: Option<SurfaceHooks>) {
        let mut chats = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match hooks {
            Some(hooks) => drop(chats.insert(chat_id.to_owned(), hooks)),
            None => drop(chats.remove(chat_id)),
        }
    }

    /// What `generation_id`'s supervisor tells when a helper of `chat_id` ends.
    pub(crate) fn of_turn(&self, chat_id: &str, generation_id: &str) -> Option<TurnStopHooks> {
        let hooks = self.0.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned()?;
        Some(TurnStopHooks { hooks, generation_id: generation_id.to_owned() })
    }
}

pub(crate) struct TurnStopHooks {
    hooks: SurfaceHooks,
    generation_id: String,
}

impl SupervisorStopHooks for TurnStopHooks {
    fn on_subagent_stop(&self, event: SupervisorStopHookEvent) {
        let ended = SubagentStop {
            generation_id: &self.generation_id,
            run_id: &event.agent_id,
            role: event.role.as_str(),
            label: &event.label,
            status: &event.status,
            summary: &event.last_assistant_message,
        };
        observe_subagent_stop(&self.hooks, &ended);
    }
}
