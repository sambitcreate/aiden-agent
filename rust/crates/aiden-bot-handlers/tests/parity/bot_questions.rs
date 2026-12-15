//! port-of: main/handlers/bot-questions.test.ts

use std::sync::Arc;

use aiden_bot_handlers::bot_questions::{BOT_ANSWER_QUESTION_CHANNEL, register_bot_question_handlers};
use aiden_bot_handlers::ipc::BotHandlerRegistry;
use aiden_bot_runtime::bot_questions::{BotQuestionRequest, BotQuestions, create_bot_questions};
use aiden_bot_runtime::error::BotSignal;
use aiden_composer_core::ask_user_question::{
    AskUserQuestion, AskUserQuestionAnswer, AskUserQuestionOption, AskUserQuestionResponse,
};
use aiden_json::{Value, json};
use pretty_assertions::assert_eq;

const WAIT_ID: &str = "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c";

fn answer(label: &str) -> Value {
    json!({
        "botId": "bot:chief",
        "waitId": WAIT_ID,
        "answer": {
            "version": 1,
            "promptId": WAIT_ID,
            "cancelled": false,
            "answers": [{ "questionIndex": 0, "kind": "option", "answer": label }]
        }
    })
}

fn setup() -> (Arc<BotQuestions>, BotHandlerRegistry, BotSignal, tokio::task::JoinHandle<AskUserQuestionResponse>) {
    let questions = Arc::new(create_bot_questions());
    let mut registry = BotHandlerRegistry::new();
    register_bot_question_handlers(&mut registry, questions.clone());
    let signal = BotSignal::new();
    let sample_questions = vec![AskUserQuestion {
        question: "Which colour should the banner use?".to_owned(),
        header: "Colour".to_owned(),
        multi_select: false,
        options: vec![
            AskUserQuestionOption { label: "Blue".to_owned(), description: "Calm.".to_owned() },
            AskUserQuestionOption { label: "Red".to_owned(), description: "Loud.".to_owned() },
        ],
    }];
    let fut = questions.request(BotQuestionRequest {
        bot_id: "bot:chief".to_owned(),
        wait_id: WAIT_ID.to_owned(),
        tool_call_id: "call-1".to_owned(),
        questions: sample_questions,
        signal: Some(signal.clone()),
    });
    let asked = tokio::spawn(async move { fut.await.unwrap() });
    (questions, registry, signal, asked)
}

/// ts: bots:answerQuestion settles the waiting question once; a repeat or stale wait id is refused
#[tokio::test]
async fn answer_question_settles_once_and_refuses_repeat_or_stale() {
    let (questions, registry, _signal, asked) = setup();
    assert_eq!(
        registry.invoke_live(BOT_ANSWER_QUESTION_CHANNEL, answer("Red")).await.unwrap(),
        json!({ "answered": true })
    );
    let response = asked.await.unwrap();
    assert_eq!(response.answers, vec![AskUserQuestionAnswer::Option { question_index: 0, answer: "Red".to_owned() }]);
    assert_eq!(
        registry.invoke_live(BOT_ANSWER_QUESTION_CHANNEL, answer("Blue")).await.unwrap(),
        json!({ "answered": false })
    );
    let stale = json!({
        "botId": "bot:chief",
        "waitId": "0000-stale",
        "answer": {
            "version": 1,
            "promptId": "0000-stale",
            "cancelled": false,
            "answers": [{ "questionIndex": 0, "kind": "option", "answer": "Blue" }]
        }
    });
    assert_eq!(registry.invoke_live(BOT_ANSWER_QUESTION_CHANNEL, stale).await.unwrap(), json!({ "answered": false }));
    assert!(questions.pending(None).is_empty());
}

/// ts: bots:answerQuestion refuses another Bot's wait id and an answer after the question was withdrawn
#[tokio::test]
async fn answer_question_refuses_other_bot_and_withdrawn_question() {
    let (questions, registry, signal, _asked) = setup();
    let mut other_bot = answer("Red");
    other_bot.as_object_mut().unwrap().insert("botId".to_owned(), json!("bot:other"));
    assert_eq!(
        registry.invoke_live(BOT_ANSWER_QUESTION_CHANNEL, other_bot).await.unwrap(),
        json!({ "answered": false })
    );
    assert_eq!(questions.pending(None).len(), 1);
    signal.abort("stopped");
    assert_eq!(
        registry.invoke_live(BOT_ANSWER_QUESTION_CHANNEL, answer("Red")).await.unwrap(),
        json!({ "answered": false })
    );
}

/// ts: bots:answerQuestion rejects malformed requests and answers the question does not accept
#[tokio::test]
async fn answer_question_rejects_malformed_and_unaccepted_answers() {
    let (questions, registry, _signal, _asked) = setup();
    let malformed = vec![
        json!(null),
        json!({ "botId": "bot:chief", "waitId": WAIT_ID, "answer": answer("Red").get("answer").unwrap(), "extra": true }),
        json!({ "botId": "bot:chief", "waitId": "../etc", "answer": answer("Red").get("answer").unwrap() }),
        json!({ "botId": "", "waitId": WAIT_ID, "answer": answer("Red").get("answer").unwrap() }),
        json!({ "botId": "bot:chief", "waitId": WAIT_ID, "answer": { "version": 1, "promptId": "q-other", "cancelled": false, "answers": [] } }),
        json!({ "botId": "bot:chief", "waitId": WAIT_ID, "answer": { "version": 2, "promptId": WAIT_ID, "cancelled": false, "answers": [] } }),
        json!({ "botId": "bot:chief", "waitId": WAIT_ID, "answer": { "version": 1, "promptId": WAIT_ID, "cancelled": false, "answers": [], "timedOut": true } }),
        json!({ "botId": "bot:chief", "waitId": WAIT_ID, "answer": { "version": 1, "promptId": WAIT_ID, "cancelled": false, "answers": [{ "questionIndex": -1, "kind": "option", "answer": "Red" }] } }),
        json!({ "botId": "bot:chief", "waitId": WAIT_ID, "answer": { "version": 1, "promptId": WAIT_ID, "cancelled": false, "answers": [{ "questionIndex": 0, "kind": "option", "answer": "Red", "extra": 1 }] } }),
        json!({ "botId": "bot:chief", "waitId": WAIT_ID, "answer": { "version": 1, "promptId": WAIT_ID, "cancelled": false, "answers": [{ "questionIndex": 0, "kind": "vote", "answer": "Red" }] } }),
    ];
    for input in malformed {
        let err = registry.invoke_live(BOT_ANSWER_QUESTION_CHANNEL, input).await.unwrap_err();
        assert!(err.contains("Invalid bot"), "unexpected: {err}");
    }
    let err = registry.invoke_live(BOT_ANSWER_QUESTION_CHANNEL, answer("Purple")).await.unwrap_err();
    assert!(err.contains("doesn\u{2019}t match"), "unexpected: {err}");

    let out_of_range = json!({
        "botId": "bot:chief",
        "waitId": WAIT_ID,
        "answer": {
            "version": 1,
            "promptId": WAIT_ID,
            "cancelled": false,
            "answers": [{ "questionIndex": 2, "kind": "option", "answer": "Red" }]
        }
    });
    let err = registry.invoke_live(BOT_ANSWER_QUESTION_CHANNEL, out_of_range).await.unwrap_err();
    assert!(err.contains("doesn\u{2019}t match"), "unexpected: {err}");
    assert_eq!(questions.pending(None).len(), 1);
}
