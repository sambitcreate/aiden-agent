//! Answering the question a Bot waits on (`AskUserQuestionComposer`'s `commit` and its close button).

use super::{BotChatEffect, BotChatPaneState, BotQuestionAnswer, BotQuestionResponse};

impl BotChatPaneState {
    /// Takes the answer to the question on show, or none where the person skips it, and goes on: to
    /// the next question, or to the Bot with every answer.
    pub(super) fn answer_question(&mut self, answer: Option<BotQuestionAnswer>) -> Option<BotChatEffect> {
        let count = self.question()?.questions.len();
        if self.question_answering {
            return None;
        }
        let mut answers = self.question_answers.clone();
        answers.extend(answer);
        if self.question_index + 1 < count {
            self.question_answers = answers;
            self.question_index += 1;
            self.clear_question_choice();
            return None;
        }
        self.respond_to_question(false, answers)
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
