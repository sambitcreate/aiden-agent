//! port-of: main/services/bot-runtime/bot-questions.test.ts

use aiden_bot_runtime::bot_questions::{BotQuestionAnswerOutcome, BotQuestionRequest, create_bot_questions};
use aiden_composer_core::ask_user_question::{
    ASK_USER_QUESTION_VERSION, AskUserQuestion, AskUserQuestionAnswer, AskUserQuestionOption,
};
use serde_json::json;

fn questions() -> Vec<AskUserQuestion> {
    vec![AskUserQuestion {
        question: "Which approach?".to_owned(),
        header: "Approach".to_owned(),
        multi_select: false,
        options: vec![
            AskUserQuestionOption { label: "Direct".to_owned(), description: "Implement it now.".to_owned() },
            AskUserQuestionOption { label: "Guided".to_owned(), description: "Explain each step.".to_owned() },
        ],
    }]
}

fn ask(signal: Option<aiden_bot_runtime::error::BotSignal>) -> BotQuestionRequest {
    BotQuestionRequest {
        bot_id: "bot-one".to_owned(),
        wait_id: "wait-one".to_owned(),
        tool_call_id: "call-one".to_owned(),
        questions: questions(),
        signal,
    }
}

fn pick(answer: &str) -> aiden_json::Value {
    let value = json!({
        "version": ASK_USER_QUESTION_VERSION,
        "promptId": "wait-one",
        "cancelled": false,
        "answers": [{ "questionIndex": 0, "kind": "option", "answer": answer }],
    });
    aiden_json::to_value(&value).unwrap()
}

/// ts: an invalid answer leaves the question waiting, and only the first valid answer settles it
#[tokio::test]
async fn an_invalid_answer_leaves_the_question_waiting_and_only_the_first_valid_answer_settles_it() {
    let registry = create_bot_questions();
    let waiting = registry.request(ask(None));
    assert_eq!(registry.answer("bot-one", "wait-one", &pick("Not an option")), BotQuestionAnswerOutcome::Invalid);
    assert_eq!(registry.pending(Some("bot-one")).len(), 1);
    assert_eq!(registry.answer("bot-one", "wait-one", &pick("Guided")), BotQuestionAnswerOutcome::Answered);
    assert_eq!(registry.answer("bot-one", "wait-one", &pick("Direct")), BotQuestionAnswerOutcome::NotWaiting);
    let answer = waiting.await.unwrap();
    assert_eq!(answer.answers, vec![AskUserQuestionAnswer::Option { question_index: 0, answer: "Guided".to_owned() }]);
    assert!(registry.pending(None).is_empty());
}

/// ts: another Bot cannot answer a question it does not own
#[tokio::test]
async fn another_bot_cannot_answer_a_question_it_does_not_own() {
    let registry = create_bot_questions();
    let waiting = registry.request(ask(None));
    assert_eq!(registry.answer("bot-two", "wait-one", &pick("Direct")), BotQuestionAnswerOutcome::NotWaiting);
    assert_eq!(registry.pending(Some("bot-one")).len(), 1);
    assert_eq!(registry.answer("bot-one", "wait-one", &pick("Direct")), BotQuestionAnswerOutcome::Answered);
    waiting.await.unwrap();
}

/// ts: asking again withdraws the stale wait, whose late abort cannot end the new one
#[tokio::test]
async fn asking_again_withdraws_the_stale_wait_whose_late_abort_cannot_end_the_new_one() {
    let registry = create_bot_questions();
    let stale = aiden_bot_runtime::error::BotSignal::new();
    let first = registry.request(ask(Some(stale.clone())));
    let second = registry.request(ask(None));
    assert!(first.await.unwrap_err().message().contains("asked again"));
    stale.abort("the old turn ended");
    assert_eq!(registry.pending(Some("bot-one")).len(), 1);
    assert_eq!(registry.answer("bot-one", "wait-one", &pick("Direct")), BotQuestionAnswerOutcome::Answered);
    let answer = second.await.unwrap();
    assert_eq!(answer.answers, vec![AskUserQuestionAnswer::Option { question_index: 0, answer: "Direct".to_owned() }]);
}

/// ts: abort rejects with its reason and records no answer, and a late answer is refused
#[tokio::test]
async fn abort_rejects_with_its_reason_and_records_no_answer_and_a_late_answer_is_refused() {
    let registry = create_bot_questions();
    let controller = aiden_bot_runtime::error::BotSignal::new();
    let waiting = registry.request(ask(Some(controller.clone())));
    controller.abort("Stopped");
    let error = waiting.await.unwrap_err();
    assert_eq!(error.message(), "Stopped");
    assert_eq!(registry.answer("bot-one", "wait-one", &pick("Direct")), BotQuestionAnswerOutcome::NotWaiting);
}

/// ts: a throwing listener cannot change how a question settles
#[tokio::test]
async fn a_throwing_listener_cannot_change_how_a_question_settles() {
    let registry = create_bot_questions();
    registry.on_change(|_| panic!("listener failed"));
    let waiting = registry.request(ask(None));
    assert_eq!(registry.answer("bot-one", "wait-one", &pick("Direct")), BotQuestionAnswerOutcome::Answered);
    let answer = waiting.await.unwrap();
    assert_eq!(answer.answers, vec![AskUserQuestionAnswer::Option { question_index: 0, answer: "Direct".to_owned() }]);
}
