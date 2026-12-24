//! The durable Bot turns running on this computer: one at a time for each Bot.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

struct ActiveTurn {
    submission_id: String,
    cancel: CancellationToken,
}

#[derive(Default)]
struct State {
    turns: HashMap<String, ActiveTurn>,
    stopped: bool,
}

/// Why [`ActiveBotTurns::begin`] refuses a Bot that runs a turn.
pub(crate) fn already_running(bot_id: &str) -> String {
    format!("Bot {bot_id} already has a running turn.")
}

/// Why a Bot takes no routine or Bot message while an interrupted turn waits.
pub(crate) const WAITS_FOR_RESUME: &str = "Bot turn was interrupted. Resume or dismiss before sending a new message.";

/// Which Bots are running a turn.
#[derive(Clone, Default)]
pub(crate) struct ActiveBotTurns {
    state: Arc<Mutex<State>>,
    ended: Arc<Notify>,
}

/// A Bot's running turn. Dropping it lets the Bot's next turn start, so drop it only once the
/// turn's session is written.
pub(crate) struct ActiveBotTurn {
    turns: ActiveBotTurns,
    bot_id: String,
}

impl Drop for ActiveBotTurn {
    fn drop(&mut self) {
        self.turns.state().turns.remove(&self.bot_id);
        self.turns.ended.notify_waiters();
    }
}

impl ActiveBotTurns {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Marks `bot_id` as running `submission_id`, unless it already runs a turn or this computer is stopping.
    pub(crate) fn begin(
        &self,
        bot_id: &str,
        submission_id: &str,
        cancel: &CancellationToken,
    ) -> Result<ActiveBotTurn, String> {
        let mut state = self.state();
        if state.stopped {
            return Err("Aiden is stopping.".to_owned());
        }
        if state.turns.contains_key(bot_id) {
            return Err(already_running(bot_id));
        }
        let turn = ActiveTurn { submission_id: submission_id.to_owned(), cancel: cancel.clone() };
        state.turns.insert(bot_id.to_owned(), turn);
        Ok(ActiveBotTurn { turns: self.clone(), bot_id: bot_id.to_owned() })
    }

    pub(crate) fn is_running(&self, bot_id: &str) -> bool {
        self.state().turns.contains_key(bot_id)
    }

    /// Whether this computer is stopping its turns.
    pub(crate) fn is_stopped(&self) -> bool {
        self.state().stopped
    }

    /// Returns once no Bot runs a turn.
    pub(crate) async fn all_idle(&self) {
        loop {
            let ended = self.ended.notified();
            tokio::pin!(ended);
            ended.as_mut().enable();
            if self.state().turns.is_empty() {
                return;
            }
            ended.await;
        }
    }

    /// Returns once `bot_id` runs no turn.
    pub(crate) async fn idle(&self, bot_id: &str) {
        loop {
            let ended = self.ended.notified();
            tokio::pin!(ended);
            ended.as_mut().enable();
            if !self.is_running(bot_id) {
                return;
            }
            ended.await;
        }
    }

    /// Stops `bot_id`'s turn and returns its submission id.
    pub(crate) fn cancel(&self, bot_id: &str) -> Option<String> {
        let state = self.state();
        let turn = state.turns.get(bot_id)?;
        turn.cancel.cancel();
        Some(turn.submission_id.clone())
    }

    /// Stops every turn and refuses new ones.
    pub(crate) fn stop(&self) {
        let mut state = self.state();
        state.stopped = true;
        for turn in state.turns.values() {
            turn.cancel.cancel();
        }
    }
}
