//! Which conversation of a Bot is meant: the one it has with the person, or one of its routines' own
//! (`HarnessTarget` in `main/services/bot-runtime/harness-host.ts`).

use aiden_bots::scheduled_routines::BotRoutineSession;

/// One conversation of a Bot. Each has its own file, lock, tools and queue.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SessionSlot {
    bot_id: String,
    routine_id: Option<String>,
}

impl SessionSlot {
    /// The Bot's own conversation, which the person reads.
    pub fn main(bot_id: impl Into<String>) -> Self {
        Self { bot_id: bot_id.into(), routine_id: None }
    }

    /// The conversation a routine runs in. Without a routine it is the Bot's own.
    pub fn of(bot_id: impl Into<String>, routine_id: Option<&str>) -> Self {
        Self { bot_id: bot_id.into(), routine_id: routine_id.map(str::to_owned) }
    }

    pub fn bot_id(&self) -> &str {
        &self.bot_id
    }

    pub fn routine_id(&self) -> Option<&str> {
        self.routine_id.as_deref()
    }

    pub fn is_main(&self) -> bool {
        self.routine_id.is_none()
    }

    /// The conversation a [`Self::run_key`] names.
    pub fn from_run_key(key: &str) -> Self {
        key.split_once('\0').map_or_else(|| Self::main(key), |(bot, routine)| Self::of(bot, Some(routine)))
    }

    /// Names the run of this conversation where a text has to: the Bot's id for its own.
    pub fn run_key(&self) -> String {
        match &self.routine_id {
            Some(routine) => format!("{}\0{routine}", self.bot_id),
            None => self.bot_id.clone(),
        }
    }
}

impl From<BotRoutineSession<'_>> for SessionSlot {
    fn from(session: BotRoutineSession<'_>) -> Self {
        Self::of(session.bot_id, session.routine_id)
    }
}
