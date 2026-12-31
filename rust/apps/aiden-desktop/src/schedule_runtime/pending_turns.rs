//! The chat turns scheduled runs are waiting for: who started each one, and how its end reaches the run.

use tokio::sync::oneshot;

use super::{ScheduleRuntime, TurnFinish};
use crate::app::App;
use crate::turn_audience::ScheduledTurn;

/// A scheduled turn in flight, by the chat it runs in.
pub(super) struct PendingTurn {
    pub(super) task_id: String,
    pub(super) stream_id: String,
    finished: oneshot::Sender<TurnFinish>,
    /// The turn's tool policy holds until its end is handed over.
    _policy: Option<ScheduledTurn>,
}

impl ScheduleRuntime {
    /// Hands the end of `chat_id`'s turn to the run that started it ([`turn_settled`]).
    pub(crate) fn follow_turn(
        &mut self,
        chat_id: &str,
        task_id: String,
        stream_id: String,
        finished: oneshot::Sender<TurnFinish>,
    ) {
        let turn = PendingTurn { task_id, stream_id, finished, _policy: self.started_policy.take() };
        self.pending.insert(chat_id.to_owned(), turn);
    }

    /// The chat and stream of each turn `task_id`'s runs wait for.
    pub(super) fn turns_of(&self, task_id: &str) -> Vec<(String, String)> {
        let of_task = self.pending.iter().filter(|(_, pending)| pending.task_id == task_id);
        of_task.map(|(chat, pending)| (chat.clone(), pending.stream_id.clone())).collect()
    }
}

/// A turn ended (`chat:done` / `chat:error`): a scheduled one hands its answer to its run.
pub(crate) fn turn_settled(app: &mut App, chat_id: &str, stream_id: &str, finish: TurnFinish) {
    let matches = app.scheduled.runtime.pending.get(chat_id).is_some_and(|p| p.stream_id == stream_id);
    if !matches {
        return;
    }
    if let Some(pending) = app.scheduled.runtime.pending.remove(chat_id) {
        drop(pending.finished.send(finish));
    }
}

/// Per frame: a scheduled turn that left the live map without a terminal event (its start was
/// refused after admission) settles with the chat's turn error.
pub(crate) fn poll(app: &mut App) -> bool {
    let gone: Vec<String> = app
        .scheduled
        .runtime
        .pending
        .iter()
        .filter(|(chat, pending)| {
            app.turns.live.get(*chat).and_then(|live| live.stream_id.as_deref()) != Some(pending.stream_id.as_str())
        })
        .map(|(chat, _)| chat.clone())
        .collect();
    for chat_id in &gone {
        if let Some(pending) = app.scheduled.runtime.pending.remove(chat_id) {
            let error = app
                .turns
                .turn_errors
                .get(chat_id)
                .cloned()
                .unwrap_or_else(|| "The scheduled generation ended before it finished.".to_owned());
            drop(pending.finished.send(TurnFinish { content: String::new(), error: Some(error), cancelled: false }));
        }
    }
    !gone.is_empty()
}
