//! Answering the question a Bot waits on (`AskUserQuestionComposer`'s `commit` and its close button).

use super::{BotChatEffect, BotChatPaneState, BotQuestionAnswer, BotQuestionResponse};

impl BotChatPaneState {
    /// Takes the answer to the question on show, or none where the person skips it, and goes on: to
    /// the next question, or to the Bot with every answer.
    pub(super) fn answer_question(&mut self, skip: bool) -> Option<BotChatEffect> {
        let count = self.question()?.questions.len();
        if self.question_answering {
            return None;
        }
        let answers = self.question_draft.go_on(skip, count)?;
        self.respond_to_question(false, answers)
    }

    pub(super) fn show_question(&mut self, index: usize) {
        let count = self.question().map_or(0, |asked| asked.questions.len());
        if !self.question_answering {
            self.question_draft.move_to(index, count);
        }
    }

    /// Closes the questionnaire: the Bot goes on without any answer.
    pub(super) fn close_question(&mut self) -> Option<BotChatEffect> {
        if self.question_answering {
            return None;
        }
        self.respond_to_question(true, Vec::new())
    }

    fn respond_to_question(&mut self, cancelled: bool, answers: Vec<BotQuestionAnswer>) -> Option<BotChatEffect> {
        let wait_id = self.question()?.wait_id.clone();
        self.question_answering = true;
        let response = BotQuestionResponse { version: 1, prompt_id: wait_id.clone(), cancelled, answers };
        Some(BotChatEffect::AnswerQuestion { bot_id: self.bot_id.clone(), wait_id, response })
    }
}
