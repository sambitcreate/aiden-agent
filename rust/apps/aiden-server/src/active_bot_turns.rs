//! The durable Bot turns running on this computer: one at a time for each Bot.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::Value;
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

/// One input for a Bot's durable conversation.
#[derive(Default)]
pub(crate) struct BotTurnInput<'a> {
    pub(crate) text: &'a str,
    /// Says who sent it: a routine's fire, another Bot's message, or else the person.
    pub(crate) request_id: Option<&'a str>,
    pub(crate) attachments: Option<Vec<Value>>,
    pub(crate) cancel: Option<CancellationToken>,
    /// How many Bot messages led here.
    pub(crate) chain_depth: u32,
    /// The Resume that runs an interrupted turn again.
    pub(crate) resume: Option<ResumedTurn<'a>>,
}

/// The interrupted turn a Resume runs again, as the same input (bot-session-service.ts:1579).
pub(crate) struct ResumedTurn<'a> {
    pub(crate) submission_id: &'a str,
    /// The Resume's own id, which only keeps a repeated Resume from running twice.
    pub(crate) request_id: Option<&'a str>,
}

/// Refuses a new input while an interrupted turn waits, and a Resume when that turn is gone.
pub(crate) fn check_can_start(session: &Value, bot_id: &str, resume: Option<&ResumedTurn<'_>>) -> Result<(), String> {
    let field = |key: &str| session.get(key).and_then(Value::as_str);
    let interrupted = field("status") == Some("interrupted");
    match resume {
        None if interrupted => Err(WAITS_FOR_RESUME.to_owned()),
        Some(turn) if !interrupted || field("interruptedSubmission") != Some(turn.submission_id) => {
            Err(format!("Bot {bot_id} has no interrupted turn to resume."))
        }
        _ => Ok(()),
    }
}

/// Why a Bot takes no new input while an interrupted turn waits.
pub(crate) const WAITS_FOR_RESUME: &str = "Bot turn was interrupted. Resume or dismiss before sending a new message.";

/// The request id behind a saved submission id, and how many Bot messages led to it. An input sent
/// with no request id has a `sub_` id made here.
pub(crate) fn request_of_submission(submission_id: &str) -> (Option<&str>, u32) {
    let request_id = Some(submission_id).filter(|id| !id.starts_with("sub_"));
    let depth = request_id.and_then(|id| id.strip_prefix("botreply:")?.rsplit_once(':')?.1.parse().ok());
    (request_id, depth.unwrap_or(0))
}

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

    /// Returns once `bot_id` runs no turn.
    pub(crate) async fn idle(&self, bot_id: &str) {
        self.until(|state| !state.turns.contains_key(bot_id)).await;
    }

    /// Returns once no Bot runs a turn.
    pub(crate) async fn all_ended(&self) {
        self.until(|state| state.turns.is_empty()).await;
    }

    async fn until(&self, done: impl Fn(&State) -> bool) {
        loop {
            let ended = self.ended.notified();
            tokio::pin!(ended);
            ended.as_mut().enable();
            if done(&self.state()) {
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
