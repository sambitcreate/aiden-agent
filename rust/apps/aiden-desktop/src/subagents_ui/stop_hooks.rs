//! The `SubagentStop` hooks of the chats whose own turns run hooks (llm-client.ts:3280-3315).

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use aiden_hooks::{SubagentStop, SurfaceHooks, observe_subagent_stop};
use aiden_subagents::supervisor::{SupervisorStopHookEvent, SupervisorStopHooks};

/// The hooks that hear about each chat's helpers, as its current turn set them. They report through
/// the sink of the app's replies, which holds the app's services, the helpers among them: quitting
/// lets go of them ([`Self::release`]).
#[derive(Default)]
pub(crate) struct ChatStopHooks(Mutex<Chats>);

#[derive(Default)]
struct Chats {
    hooks: HashMap<String, SurfaceHooks>,
    /// The app let go of its hooks; what a turn sets later is not kept.
    released: bool,
}

impl ChatStopHooks {
    /// The turn of `chat_id` now starting tells `hooks`, or nobody.
    pub(crate) fn set(&self, chat_id: &str, hooks: Option<SurfaceHooks>) {
        let mut chats = self.chats();
        let earlier = match hooks.filter(|_| !chats.released) {
            Some(hooks) => chats.hooks.insert(chat_id.to_owned(), hooks),
            None => chats.hooks.remove(chat_id),
        };
        drop(chats);
        drop(earlier);
    }

    /// What `generation_id`'s supervisor tells when a helper of `chat_id` ends.
    pub(crate) fn of_turn(&self, chat_id: &str, generation_id: &str) -> Option<TurnStopHooks> {
        let hooks = self.chats().hooks.get(chat_id).cloned()?;
        Some(TurnStopHooks { hooks, generation_id: generation_id.to_owned() })
    }

    /// Quit: lets go of every chat's hooks.
    pub(crate) fn release(&self) {
        let mut chats = self.chats();
        chats.released = true;
        // Dropped after the lock: they may be the last to hold what they let go of.
        let hooks = std::mem::take(&mut chats.hooks);
        drop(chats);
        drop(hooks);
    }

    fn chats(&self) -> MutexGuard<'_, Chats> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    /// A chat's hooks that hold `app` through the sink they report to.
    fn holding(app: &Arc<()>) -> SurfaceHooks {
        let app = Arc::clone(app);
        aiden_hooks::chat_surface_hooks(
            "chat",
            "/folder",
            None,
            Arc::new(|| unreachable!("no helper ends here")),
            Some(Arc::new(move |_| drop(Arc::clone(&app)))),
        )
    }

    #[test]
    fn a_closed_app_is_held_by_no_chats_hooks() {
        let (app, kept) = (Arc::new(()), ChatStopHooks::default());
        kept.set("chat", Some(holding(&app)));
        assert!(kept.of_turn("chat", "generation").is_some());
        kept.release();
        assert_eq!(Arc::strong_count(&app), 1);
        // A turn that was still starting as the app closed.
        kept.set("chat", Some(holding(&app)));
        assert!(kept.of_turn("chat", "generation").is_none());
        assert_eq!(Arc::strong_count(&app), 1);
    }
}
