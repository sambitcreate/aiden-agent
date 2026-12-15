//! IPC handler for answering Bot questions (`bots:answerQuestion`).
//! Port of `main/handlers/bot-questions.ts`.

use std::sync::Arc;

use aiden_bot_runtime::bot_questions::{BotQuestionAnswerOutcome, BotQuestions};
use aiden_json::json;

use crate::bot_params::parse_bot_question_answer;
use crate::ipc::HandlerRegistrar;

/// IPC channel name for answering a Bot's waiting question.
pub const BOT_ANSWER_QUESTION_CHANNEL: &str = "bots:answerQuestion";

/// Register `bots:answerQuestion`.
pub fn register_bot_question_handlers<R: HandlerRegistrar>(registrar: &mut R, questions: Arc<BotQuestions>) {
    registrar.register(
        BOT_ANSWER_QUESTION_CHANNEL,
        Arc::new(move |_owner, input| {
            let questions = questions.clone();
            Box::pin(async move {
                let parsed = parse_bot_question_answer(&input)?;
                let answer_value = aiden_json::to_value(&parsed.answer).map_err(|e| e.to_string())?;
                let outcome = questions.answer(&parsed.bot_id, &parsed.wait_id, &answer_value);
                if outcome == BotQuestionAnswerOutcome::Invalid {
                    return Err("That answer doesn\u{2019}t match the question.".to_owned());
                }
                Ok(json!({ "answered": outcome == BotQuestionAnswerOutcome::Answered }))
            })
        }),
    );
}
