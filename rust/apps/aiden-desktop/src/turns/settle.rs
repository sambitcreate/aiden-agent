//! What a turn that ended tells everything that waits on it (the end of `llm-client.ts`'s run).
//!
//! A reply that could not be saved is a failed turn, whatever the model answered: the chat shows
//! the error, the queue waits, a scheduled run records it, and no waiting chat is told "done".

use aiden_chat_orchestration::child_chats::run_core::StreamState;
use aiden_generation_core::contracts::GenerationEnd;

use crate::app::App;

/// How `App::finish_turn` left the turn.
#[derive(Debug, Default)]
pub(super) struct FinishedTurn {
    /// The run's own error, or the one that says its reply was not saved.
    pub error: Option<String>,
    /// The turn's reply is in the chat.
    pub reply_saved: bool,
}

impl App {
    /// Settles a run that ended, with `error` when it failed.
    pub(super) fn turn_ended(&mut self, chat_id: &str, stream_id: &str, end: &GenerationEnd, error: Option<String>) {
        let completed = error.is_none();
        // A quit leaves no composer to give the prompt back to, so it stays in the chat.
        let quitting = self.services.quit.is_committed();
        let taken_back = if completed && !quitting { self.prompt_to_take_back(chat_id, end) } else { None };
        let finished = self.finish_turn(chat_id, end, error);
        // The reference belongs to the reply this run saved, never to the one before it.
        if finished.reply_saved {
            self.services.subagents.attach_reference_to_latest_assistant(chat_id, stream_id);
        }
        // TS run `finally`: `subagentRuntimeRegistry.abortGeneration(streamId)`.
        self.services.subagents.generation_settled(stream_id);
        let failed = finished.error.is_some();
        if let Some(prompt) = taken_back.filter(|_| !failed) {
            self.take_prompt_back(chat_id, prompt);
        }
        if self.transcript.chat_id == chat_id {
            self.reload_transcript();
        }
        // NOTE R-sched-A1: a scheduled run reads its answer or its failure here (`finishLlm`).
        crate::schedule_runtime::turn_settled(
            self,
            chat_id,
            stream_id,
            crate::schedule_runtime::TurnFinish {
                content: end.content.as_deref().unwrap_or_default().to_owned(),
                error: finished.error,
                cancelled: end.cancelled,
            },
        );
        if completed {
            self.refresh_workspace_files();
        }
        // NOTE R-git2: `chats:settled` refreshes the chat workspace's working-tree reads.
        crate::git_queries::turn_settled(self, chat_id);
        crate::tts::agent::reply_ended(self, chat_id, !failed && !end.cancelled);
        super::queue::turn_finished(self, chat_id, failed, end.cancelled);
        // NOTE S-final2: `goalTurnHooks().runSettled(...)`: the goal looks at the chat. Main calls a
        // run with an unsaved reply a success here, so its goal pays for a look at a chat that has
        // no reply; this one is failed.
        self.goal_run_settled(chat_id, stream_id, end.cancelled, failed && !end.cancelled);
        let child_state = match (end.cancelled, failed) {
            (true, _) => StreamState::Cancelled,
            (false, true) => StreamState::Error,
            (false, false) => StreamState::Done,
        };
        self.services.child_chats.runs.set_terminal(chat_id, stream_id, child_state);
    }
}

#[cfg(test)]
mod tests;
