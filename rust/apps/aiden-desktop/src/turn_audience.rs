//! The one answer to "who does this turn serve" (TS `chatTurnAudience(options)`): the generation
//! service hands each starting turn's own start options to the tool catalog
//! ([`aiden_chat_orchestration::service::ToolCatalog::begin_turn`]), which records them here per
//! chat. The subagent declaration and its refusals, `child_chats`' lead-turn refusal and the
//! helper profile lookup read this record instead of re-deriving the audience from the chat's
//! saved history. The tool policy of a scheduled task's turn is kept here too, for that turn alone.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_chat_orchestration::unattended_turn::UnattendedTurn;
use aiden_schedule::execution_policy::ScheduledGenerationToolPolicy;

/// Each chat's current turn start options.
#[derive(Debug, Default)]
pub struct TurnAudiences {
    turns: Mutex<HashMap<String, UnattendedTurn>>,
    withheld_skills: Mutex<HashMap<String, Vec<&'static str>>>,
    /// The scheduled turn that holds each chat, and what it may use.
    scheduled: Mutex<HashMap<String, (u64, ScheduledGenerationToolPolicy)>>,
    next_scheduled: AtomicU64,
}

impl TurnAudiences {
    /// The turn of `chat_id` now starting runs with `turn`'s options.
    pub fn record(&self, chat_id: &str, turn: &UnattendedTurn) {
        self.turns.lock().unwrap_or_else(PoisonError::into_inner).insert(chat_id.to_owned(), turn.clone());
    }

    /// The start options of `chat_id`'s current (or latest) turn; `None` before its first turn.
    pub fn get(&self, chat_id: &str) -> Option<UnattendedTurn> {
        self.turns.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned()
    }

    /// The built-in skills (by stable id) `chat_id`'s starting turn has no tools for. Its prompt and its `skill`
    /// tool leave out the same ones.
    pub fn withhold_skills(&self, chat_id: &str, ids: Vec<&'static str>) {
        self.withheld_skills.lock().unwrap_or_else(PoisonError::into_inner).insert(chat_id.to_owned(), ids);
    }

    /// The built-in skills `chat_id`'s current (or latest) turn goes without.
    pub fn withheld_skills(&self, chat_id: &str) -> Vec<&'static str> {
        self.withheld_skills.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned().unwrap_or_default()
    }

    /// The chat's current turn, or an ordinary attended turn when none started yet.
    pub fn of(&self, chat_id: &str) -> UnattendedTurn {
        self.get(chat_id).unwrap_or_default()
    }

    /// A scheduled task's turn starts in `chat_id` and uses its tools under `policy`, until the
    /// answer is dropped.
    #[must_use]
    pub fn hold_for_task(self: &Arc<Self>, chat_id: &str, policy: ScheduledGenerationToolPolicy) -> ScheduledTurn {
        let id = self.next_scheduled.fetch_add(1, Ordering::Relaxed);
        self.scheduled.lock().unwrap_or_else(PoisonError::into_inner).insert(chat_id.to_owned(), (id, policy));
        ScheduledTurn { audiences: Arc::clone(self), chat_id: chat_id.to_owned(), id }
    }

    /// Whether a scheduled task's turn holds `chat_id`, from before it has its tools until it ended.
    pub fn task_holds(&self, chat_id: &str) -> bool {
        self.scheduled.lock().unwrap_or_else(PoisonError::into_inner).contains_key(chat_id)
    }

    /// The tool policy of `chat_id`'s current turn, when that turn is a scheduled task's. A turn that
    /// started without `scheduledRun` never answers to a task's policy, whatever waits in its chat.
    pub fn task_policy(&self, chat_id: &str) -> Option<ScheduledGenerationToolPolicy> {
        if !self.of(chat_id).scheduled_run {
            return None;
        }
        self.scheduled.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).map(|(_, policy)| policy.clone())
    }
}

/// One scheduled turn's hold on its chat ([`TurnAudiences::hold_for_task`]).
#[derive(Debug)]
pub struct ScheduledTurn {
    audiences: Arc<TurnAudiences>,
    chat_id: String,
    id: u64,
}

impl Drop for ScheduledTurn {
    fn drop(&mut self) {
        let mut scheduled = self.audiences.scheduled.lock().unwrap_or_else(PoisonError::into_inner);
        if scheduled.get(&self.chat_id).is_some_and(|(id, _)| *id == self.id) {
            scheduled.remove(&self.chat_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_only() -> ScheduledGenerationToolPolicy {
        ScheduledGenerationToolPolicy {
            exclude_tool_names: ["subagent".to_owned()].into(),
            allow_mcp_tools: false,
            mcp_server_ids: None,
            mcp_server_bindings: None,
            provider_fingerprint: None,
            mode: None,
        }
    }

    fn started(scheduled_run: bool) -> UnattendedTurn {
        UnattendedTurn { scheduled_run, ..UnattendedTurn::default() }
    }

    #[test]
    fn a_persons_turn_never_answers_to_the_policy_of_a_task_that_waits_in_its_chat() {
        let app = Arc::new(TurnAudiences::default());
        app.record("chat", &started(false));
        let hold = app.hold_for_task("chat", read_only());
        assert!(app.task_holds("chat"));
        assert_eq!(app.task_policy("chat"), None, "the person's turn keeps its tools");

        app.record("chat", &started(true));
        assert!(app.task_policy("chat").is_some());
        drop(hold);
        assert!(!app.task_holds("chat"));
        assert_eq!(app.task_policy("chat"), None);
    }

    #[test]
    fn a_task_in_one_app_changes_nothing_for_the_same_chat_id_in_another() {
        let (one, other) = (Arc::new(TurnAudiences::default()), Arc::new(TurnAudiences::default()));
        one.record("chat", &started(true));
        other.record("chat", &started(true));
        let _hold = one.hold_for_task("chat", read_only());
        assert!(one.task_policy("chat").is_some());
        assert_eq!(other.task_policy("chat"), None);
        assert!(!other.task_holds("chat"));
    }

    #[test]
    fn the_end_of_an_earlier_task_leaves_the_policy_of_the_next_one() {
        let app = Arc::new(TurnAudiences::default());
        app.record("chat", &started(true));
        let first = app.hold_for_task("chat", read_only());
        let second = app.hold_for_task("chat", read_only());
        drop(first);
        assert!(app.task_policy("chat").is_some());
        drop(second);
        assert_eq!(app.task_policy("chat"), None);
    }
}
