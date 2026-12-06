//! port-of: main/services/ask-user-question-extension.test.ts

use std::sync::{Arc, Mutex};

use aiden_agent_core::{CancelSignal, ToolUpdates};
use aiden_composer_core::ask_user_question::{
    ASK_USER_MAX_TIMEOUT_SECONDS, ASK_USER_MIN_TIMEOUT_SECONDS, ASK_USER_UNATTENDED_TIMEOUT_SECONDS,
    AskUserQuestionAnswer, AskUserQuestionResponse,
};
use aiden_extensions::ask_user_question::{
    AskUserQuestionExtensionScope, create_ask_user_question_extension, resolve_ask_user_question_timeout_ms,
    should_enable_ask_user_question_extension,
};
use aiden_json::{Object, Value, json};
use aiden_pi_ai::Content;
use aiden_tools::seam::{ExecutionMode, ReplayPolicy};

fn obj(v: Value) -> Object {
    match v {
        Value::Object(o) => o,
        _ => panic!("expected object"),
    }
}

fn first_text(content: &[Content]) -> String {
    match content.first() {
        Some(Content::Text(t)) => t.text.clone(),
        _ => String::new(),
    }
}

fn one_question_json() -> Value {
    json!([{
        "question": "Which approach?",
        "header": "Approach",
        "options": [
            { "label": "Direct", "description": "Implement it now." },
            { "label": "Guided", "description": "Explain each step." }
        ]
    }])
}

/// ts: Ask User Question runs in attended desktop and paired-device chats, including Bots
#[test]
fn ask_user_question_runs_in_attended_desktop_and_paired_device_chats_including_bots() {
    let base = AskUserQuestionExtensionScope {
        usage_source: Some("chat".to_owned()),
        interaction_surface: Some("desktop".to_owned()),
        assistant_mode: false,
        bot_bound: false,
        renderer_owner: true,
        remote_owner: false,
        excluded: false,
    };
    assert!(should_enable_ask_user_question_extension(&base));
    assert!(!should_enable_ask_user_question_extension(&AskUserQuestionExtensionScope {
        renderer_owner: false,
        ..base.clone()
    }));
    assert!(should_enable_ask_user_question_extension(&AskUserQuestionExtensionScope {
        renderer_owner: false,
        remote_owner: true,
        ..base.clone()
    }));
    assert!(!should_enable_ask_user_question_extension(&AskUserQuestionExtensionScope {
        renderer_owner: false,
        remote_owner: false,
        ..base.clone()
    }));
    assert!(!should_enable_ask_user_question_extension(&AskUserQuestionExtensionScope {
        interaction_surface: Some("telegram".to_owned()),
        ..base.clone()
    }));
    assert!(!should_enable_ask_user_question_extension(&AskUserQuestionExtensionScope {
        assistant_mode: true,
        ..base.clone()
    }));
    assert!(should_enable_ask_user_question_extension(&AskUserQuestionExtensionScope {
        bot_bound: true,
        ..base.clone()
    }));
    assert!(!should_enable_ask_user_question_extension(&AskUserQuestionExtensionScope {
        bot_bound: true,
        interaction_surface: Some("telegram".to_owned()),
        ..base
    }));
}

/// ts: a Bot turn can offer five quick replies, but not six
#[tokio::test]
async fn a_bot_turn_can_offer_five_quick_replies_but_not_six() {
    let bot_scope = AskUserQuestionExtensionScope {
        usage_source: Some("chat".to_owned()),
        interaction_surface: Some("desktop".to_owned()),
        assistant_mode: false,
        bot_bound: true,
        renderer_owner: true,
        remote_owner: false,
        excluded: false,
    };
    assert!(should_enable_ask_user_question_extension(&bot_scope));
    let asked: Arc<Mutex<Vec<usize>>> = Arc::default();
    let asked_cb = asked.clone();
    let ext = create_ask_user_question_extension(Arc::new(move |_id, questions, _sig, _timeout| {
        let asked_cb = asked_cb.clone();
        Box::pin(async move {
            asked_cb.lock().unwrap().push(questions[0].options.len());
            AskUserQuestionResponse {
                prompt_id: "q-bot".to_owned(),
                cancelled: false,
                answers: vec![AskUserQuestionAnswer::Option {
                    question_index: 0,
                    answer: questions[0].options[4].label.clone(),
                }],
                timed_out: false,
            }
        })
    }));
    let tool = ext.tools().into_iter().next().unwrap();
    let labels = ["This works", "Vegetarian", "No seafood", "Cooking for two", "Shorter Sunday cook"];
    let opts: Vec<Value> = labels.iter().map(|l| json!({ "label": l, "description": format!("{l} plan") })).collect();
    let result = tool
        .execute(
            "call-bot",
            obj(json!({ "questions": [{ "question": "Want me to tweak this?", "header": "Meal plan", "options": opts }] })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    let text = first_text(&result.content);
    assert_eq!(*asked.lock().unwrap(), vec![5]);
    assert!(text.contains("Answer: Shorter Sunday cook"), "{text}");

    let mut six = opts;
    six.push(json!({ "label": "Batch cook", "description": "Batch cook plan" }));
    let err = tool
        .execute(
            "call-bot-six",
            obj(json!({ "questions": [{ "question": "Too many?", "header": "Meal plan", "options": six }] })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("questionnaire is invalid"), "{err}");
    assert_eq!(*asked.lock().unwrap(), vec![5]);
}

/// ts: tool returns selected and skipped answers without replaying an interruption
#[tokio::test]
async fn tool_returns_selected_and_skipped_answers_without_replaying_an_interruption() {
    let ext = create_ask_user_question_extension(Arc::new(|_id, questions, _sig, _timeout| {
        Box::pin(async move {
            AskUserQuestionResponse {
                prompt_id: "q-one".to_owned(),
                cancelled: false,
                answers: vec![AskUserQuestionAnswer::Option {
                    question_index: 0,
                    answer: questions[0].options[0].label.clone(),
                }],
                timed_out: false,
            }
        })
    }));
    let tool = ext.tools().into_iter().next().unwrap();
    assert_eq!(tool.execution_mode(), Some(ExecutionMode::Sequential));
    assert_eq!(tool.replay(), Some(ReplayPolicy::Never));
    let result = tool
        .execute(
            "call-one",
            obj(json!({
                "questions": [
                    {
                        "question": "Which approach?",
                        "header": "Approach",
                        "options": [
                            { "label": "Direct", "description": "Implement it now." },
                            { "label": "Guided", "description": "Explain each step." }
                        ]
                    },
                    {
                        "question": "How detailed?",
                        "header": "Detail",
                        "options": [
                            { "label": "Concise", "description": "Only the essentials." },
                            { "label": "Detailed", "description": "Include edge cases." }
                        ]
                    }
                ]
            })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    let text = first_text(&result.content);
    assert!(text.contains("Answer: Direct"), "{text}");
    assert!(text.contains("Answer: Skipped"), "{text}");
    assert_eq!(
        result.details,
        Some(json!({
            "version": 1,
            "outcome": "answered",
            "items": [
                { "question": "Which approach?", "header": "Approach", "kind": "option", "answers": ["Direct"] },
                { "question": "How detailed?", "header": "Detail", "kind": "skipped", "answers": [] }
            ]
        }))
    );
}

/// ts: a stopped run leaves no recap, while a dismissed questionnaire records it
#[tokio::test]
async fn a_stopped_run_leaves_no_recap_while_a_dismissed_questionnaire_records_it() {
    let ext = create_ask_user_question_extension(Arc::new(|_id, _q, _sig, _timeout| {
        Box::pin(async move {
            AskUserQuestionResponse {
                prompt_id: "q-one".to_owned(),
                cancelled: true,
                answers: Vec::new(),
                timed_out: false,
            }
        })
    }));
    let tool = ext.tools().into_iter().next().unwrap();
    let closed = tool
        .execute(
            "call-closed",
            obj(json!({ "questions": one_question_json() })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        closed.details,
        Some(json!({
            "version": 1,
            "outcome": "dismissed",
            "items": [{ "question": "Which approach?", "header": "Approach", "kind": "skipped", "answers": [] }]
        }))
    );

    let stopped_signal = CancelSignal::new();
    stopped_signal.cancel();
    let stopped = tool
        .execute("call-stopped", obj(json!({ "questions": one_question_json() })), stopped_signal, ToolUpdates::new())
        .await
        .unwrap();
    assert_eq!(stopped.details, None);
}

/// ts: a timed-out questionnaire tells the agent to proceed on its own judgement
#[tokio::test]
async fn a_timed_out_questionnaire_tells_the_agent_to_proceed_on_its_own_judgement() {
    let requested_timeouts: Arc<Mutex<Vec<Option<f64>>>> = Arc::default();
    let req_cb = requested_timeouts.clone();
    let ext = create_ask_user_question_extension(Arc::new(move |_id, _q, _sig, timeout| {
        let req_cb = req_cb.clone();
        Box::pin(async move {
            req_cb.lock().unwrap().push(timeout);
            AskUserQuestionResponse {
                prompt_id: "q-one".to_owned(),
                cancelled: true,
                answers: Vec::new(),
                timed_out: true,
            }
        })
    }));
    let tool = ext.tools().into_iter().next().unwrap();
    let result = tool
        .execute(
            "call-timed",
            obj(json!({ "questions": one_question_json(), "timeoutSeconds": 5 })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    let text = first_text(&result.content);
    assert!(text.contains("No answer was received"), "{text}");
    assert!(text.contains("best judgement"), "{text}");
    assert!(!text.contains("closed the questionnaire"), "{text}");
    assert_eq!(*requested_timeouts.lock().unwrap(), vec![Some(ASK_USER_MIN_TIMEOUT_SECONDS)]);

    let _ = tool
        .execute(
            "call-untimed",
            obj(json!({ "questions": one_question_json() })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(*requested_timeouts.lock().unwrap(), vec![Some(ASK_USER_MIN_TIMEOUT_SECONDS), None]);
}

/// ts: attended owners wait unless asked; unattended owners always get a capped deadline
#[test]
fn attended_owners_wait_unless_asked_unattended_owners_always_get_a_capped_deadline() {
    let cap = ASK_USER_UNATTENDED_TIMEOUT_SECONDS * 1_000.0;
    assert_eq!(resolve_ask_user_question_timeout_ms(None, false, None), None);
    assert_eq!(resolve_ask_user_question_timeout_ms(Some(120.0), false, None), Some(120_000.0));
    assert_eq!(
        resolve_ask_user_question_timeout_ms(Some(ASK_USER_MAX_TIMEOUT_SECONDS * 10.0), false, None),
        Some(ASK_USER_MAX_TIMEOUT_SECONDS * 1_000.0)
    );
    assert_eq!(resolve_ask_user_question_timeout_ms(None, true, None), Some(cap));
    assert_eq!(resolve_ask_user_question_timeout_ms(Some(60.0), true, None), Some(60_000.0));
    assert_eq!(resolve_ask_user_question_timeout_ms(Some(3_600.0), true, None), Some(cap));
    assert_eq!(resolve_ask_user_question_timeout_ms(None, true, Some(1_800.0)), Some(1_800_000.0));
    assert_eq!(resolve_ask_user_question_timeout_ms(Some(3_600.0), true, Some(1_800.0)), Some(1_800_000.0));
    assert_eq!(resolve_ask_user_question_timeout_ms(Some(60.0), true, Some(1_800.0)), Some(60_000.0));
}
