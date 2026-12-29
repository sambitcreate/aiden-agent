//! The one answer to "who does this turn serve" (TS `chatTurnAudience(options)`): the generation
//! service hands each starting turn's own start options to the tool catalog
//! ([`aiden_chat_orchestration::service::ToolCatalog::begin_turn`]), which records them here per
//! chat. The subagent declaration and its refusals, `child_chats`' lead-turn refusal and the
//! helper profile lookup read this record instead of re-deriving the audience from the chat's
//! saved history.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use aiden_chat_orchestration::unattended_turn::UnattendedTurn;

/// Each chat's current turn start options.
#[derive(Debug, Default)]
pub struct TurnAudiences {
    turns: Mutex<HashMap<String, UnattendedTurn>>,
    withheld_skills: Mutex<HashMap<String, Vec<&'static str>>>,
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
}
