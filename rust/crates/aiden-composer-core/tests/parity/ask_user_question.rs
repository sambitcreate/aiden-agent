//! port-of: renderer/shared/ask-user-question.test.ts

use aiden_composer_core::ask_user_question::{
    ASK_USER_MAX_LABEL_LENGTH, ASK_USER_RECAP_MAX_CUSTOM_LENGTH, AskUserQuestion, AskUserQuestionAnswer,
    AskUserQuestionRecap, AskUserQuestionResponse, AskUserRecapItem, AskUserRecapKind, AskUserRecapOutcome,
    ask_user_question_ms_until_expiry, build_ask_user_question_recap, format_ask_user_question_answers,
    format_late_ask_user_question_follow_up, normalize_ask_user_timeout_seconds, parse_ask_user_question_prompt,
    parse_ask_user_question_recap, parse_ask_user_question_response, parse_ask_user_questions, parse_iso_instant,
    parse_recommended_option_label, recommended_ask_user_answers, retain_expired_ask_user_question_for_late_answer,
    summarize_ask_user_question_response,
};
use aiden_json::{Value, json};

fn questions() -> Value {
    json!([{
        "question": "How should I help?",
        "header": "Approach",
        "options": [
            {"label": "Do it", "description": "Take action and produce the result."},
            {"label": "Guide me", "description": "Walk through it collaboratively."}
        ]
    }])
}

fn parsed(value: Value) -> Vec<AskUserQuestion> {
    parse_ask_user_questions(&value).unwrap()
}

fn option(question_index: usize, answer: &str) -> AskUserQuestionAnswer {
    AskUserQuestionAnswer::Option { question_index, answer: answer.into() }
}

fn multi(question_index: usize, selected: &[&str]) -> AskUserQuestionAnswer {
    AskUserQuestionAnswer::Multi { question_index, selected: selected.iter().map(|s| (*s).to_owned()).collect() }
}

fn custom(question_index: usize, answer: &str) -> AskUserQuestionAnswer {
    AskUserQuestionAnswer::Custom { question_index, answer: answer.into() }
}

fn with_options(options: Value) -> Value {
    let mut question = questions().as_array().unwrap()[0].clone();
    question.as_object_mut().unwrap().insert("options", options);
    json!([question])
}

/// ts: questionnaire contract normalizes the bounded upstream shape
#[test]
fn questionnaire_contract_normalizes_the_bounded_upstream_shape() {
    let normalized = parsed(questions());
    assert_eq!(normalized.len(), 1);
    assert_eq!(normalized[0].question, "How should I help?");
    assert_eq!(normalized[0].header, "Approach");
    assert!(!normalized[0].multi_select);
    assert_eq!(normalized[0].options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(), ["Do it", "Guide me"]);
    assert_eq!(parse_ask_user_questions(&json!([])), None);
    let options = questions().as_array().unwrap()[0].get("options").unwrap().as_array().unwrap().clone();
    let mut repeated = options.clone();
    repeated.push(options[0].clone());
    assert_eq!(parse_ask_user_questions(&with_options(Value::Array(repeated))), None);
    let reserved =
        vec![json!({"label": "Other", "description": "Reserved for the automatic custom row."}), options[1].clone()];
    assert_eq!(parse_ask_user_questions(&with_options(Value::Array(reserved))), None);
}

/// ts: renderer accepts only owner-routed prompt envelopes and advertised answers
#[test]
fn renderer_accepts_only_owner_routed_prompt_envelopes_and_advertised_answers() {
    let prompt = parse_ask_user_question_prompt(&json!({
        "version": 1, "promptId": "q-one", "streamId": "s-one", "toolCallId": "provider_call-one", "questions": questions()
    }))
    .unwrap();
    assert_eq!(
        parse_ask_user_question_response(
            &json!({"version": 1, "promptId": "q-one", "cancelled": false,
                    "answers": [{"questionIndex": 0, "kind": "option", "answer": "Guide me"}]}),
            &prompt,
        ),
        Some(AskUserQuestionResponse {
            prompt_id: "q-one".into(),
            cancelled: false,
            answers: vec![option(0, "Guide me")],
            timed_out: false,
        })
    );
    assert_eq!(
        parse_ask_user_question_response(
            &json!({"version": 1, "promptId": "q-one", "cancelled": false,
                    "answers": [{"questionIndex": 0, "kind": "option", "answer": "Invented"}]}),
            &prompt,
        ),
        None
    );
}

/// ts: prompt deadlines are strict instants and owners cannot forge a timeout
#[test]
fn prompt_deadlines_are_strict_instants_and_owners_cannot_forge_a_timeout() {
    let envelope = |expires_at: &str| {
        json!({"version": 1, "promptId": "q-timed", "streamId": "s-timed", "toolCallId": "call-timed",
               "questions": questions(), "expiresAt": expires_at})
    };
    let timed = parse_ask_user_question_prompt(&envelope("2026-09-27T10:05:00.000Z")).unwrap();
    assert_eq!(timed.expires_at.as_deref(), Some("2026-09-27T10:05:00.000Z"));
    assert_eq!(parse_ask_user_question_prompt(&envelope("in five minutes")), None);
    assert_eq!(parse_ask_user_question_prompt(&envelope("September 27, 2026 10:05")), None);
    let now = parse_iso_instant("2026-09-27T10:04:00.000Z").unwrap();
    assert_eq!(ask_user_question_ms_until_expiry(timed.expires_at.as_deref(), now), Some(60_000.0));
    assert_eq!(ask_user_question_ms_until_expiry(timed.expires_at.as_deref(), now + 120_000.0), Some(0.0));
    assert_eq!(ask_user_question_ms_until_expiry(None, now), None);
    assert_eq!(retain_expired_ask_user_question_for_late_answer(Some(&timed), now), None);
    assert_eq!(retain_expired_ask_user_question_for_late_answer(Some(&timed), now + 120_000.0), Some(&timed));
    let untimed = aiden_composer_core::ask_user_question::AskUserQuestionPrompt { expires_at: None, ..timed.clone() };
    assert_eq!(retain_expired_ask_user_question_for_late_answer(Some(&untimed), now), None);

    let response = parse_ask_user_question_response(
        &json!({"version": 1, "promptId": "q-timed", "cancelled": true, "answers": [], "timedOut": true}),
        &timed,
    )
    .unwrap();
    assert!(!response.timed_out);
}

/// ts: timeout requests clamp into the supported window
#[test]
fn timeout_requests_clamp_into_the_supported_window() {
    assert_eq!(normalize_ask_user_timeout_seconds(None), None);
    assert_eq!(normalize_ask_user_timeout_seconds(Some(&json!("300"))), None);
    assert_eq!(normalize_ask_user_timeout_seconds(Some(&Value::Number(f64::NAN))), None);
    assert_eq!(normalize_ask_user_timeout_seconds(Some(&json!(1))), Some(30.0));
    assert_eq!(normalize_ask_user_timeout_seconds(Some(&json!(299.6))), Some(300.0));
    assert_eq!(normalize_ask_user_timeout_seconds(Some(&json!(86_400))), Some(3_600.0));
}

/// ts: a late answer becomes a readable follow-up and an empty one offers nothing
#[test]
fn a_late_answer_becomes_a_readable_follow_up_and_an_empty_one_offers_nothing() {
    let mut list = questions().as_array().unwrap().clone();
    list.push(json!({
        "question": "Which extras?",
        "header": "Extras",
        "multiSelect": true,
        "options": [{"label": "Tests", "description": "Add tests."}, {"label": "Docs", "description": "Update docs."}]
    }));
    let questions = parsed(Value::Array(list));
    let follow_up = format_late_ask_user_question_follow_up(&questions, &[multi(1, &["Tests", "Docs"])]).unwrap();
    assert!(follow_up.contains("expired before I replied"));
    assert!(follow_up.contains("1. How should I help?\nAnswer: Skipped"));
    assert!(follow_up.contains("2. Which extras?\nAnswer: Tests, Docs"));
    assert_eq!(format_late_ask_user_question_follow_up(&questions, &[]), None);
}

fn two() -> Vec<AskUserQuestion> {
    parsed(json!([
        {"question": "Which colour?", "header": "Colour", "multiSelect": false,
         "options": [{"label": "Blue", "description": "b"}, {"label": "Red", "description": "r"}]},
        {"question": "Which sizes?", "header": "Sizes", "multiSelect": true,
         "options": [{"label": "S", "description": "s"}, {"label": "M", "description": "m"}]}
    ]))
}

/// ts: an answer summary reads as the person's reply
#[test]
fn an_answer_summary_reads_as_the_persons_reply() {
    let two = two();
    assert_eq!(summarize_ask_user_question_response(&two[..1], false, &[option(0, "Blue")]), "Blue");
    assert_eq!(
        summarize_ask_user_question_response(&two, false, &[multi(1, &["S", "M"])]),
        "Colour: Skipped\nSizes: S, M"
    );
    assert_eq!(summarize_ask_user_question_response(&two, true, &[]), "Skipped");
}

fn recap_questions() -> Vec<AskUserQuestion> {
    let mut list = two();
    list.extend(parsed(json!([
        {"question": "Anything else?", "header": "Notes", "multiSelect": false,
         "options": [{"label": "No", "description": "n"}, {"label": "Yes", "description": "y"}]},
        {"question": "Ship it?", "header": "Ship", "multiSelect": false,
         "options": [{"label": "Now", "description": "n"}, {"label": "Later", "description": "l"}]}
    ])));
    list
}

fn item(question: &str, header: &str, kind: AskUserRecapKind, answers: &[&str]) -> AskUserRecapItem {
    AskUserRecapItem {
        question: question.into(),
        header: header.into(),
        kind,
        answers: answers.iter().map(|s| (*s).to_owned()).collect(),
    }
}

/// ts: a recap keeps each question beside what the owner chose
#[test]
fn a_recap_keeps_each_question_beside_what_the_owner_chose() {
    let questions = recap_questions();
    let recap = build_ask_user_question_recap(
        &questions,
        false,
        false,
        &[option(0, "Blue"), multi(1, &["M", "S"]), custom(2, "Use the\u{0007} staging bucket")],
    )
    .unwrap();
    assert_eq!(
        recap,
        AskUserQuestionRecap {
            outcome: AskUserRecapOutcome::Answered,
            items: vec![
                item("Which colour?", "Colour", AskUserRecapKind::Option, &["Blue"]),
                item("Which sizes?", "Sizes", AskUserRecapKind::Multi, &["M", "S"]),
                // Terminal controls never reach the transcript.
                item("Anything else?", "Notes", AskUserRecapKind::Custom, &["Use the  staging bucket"]),
                item("Ship it?", "Ship", AskUserRecapKind::Skipped, &[]),
            ],
        }
    );
    assert_eq!(parse_ask_user_question_recap(&recap.to_value()), Some(recap));

    let long = build_ask_user_question_recap(
        &questions[2..3],
        false,
        false,
        &[custom(0, &"x".repeat(ASK_USER_RECAP_MAX_CUSTOM_LENGTH + 50))],
    )
    .unwrap();
    let clipped = &long.items[0].answers[0];
    assert_eq!(clipped.chars().count(), ASK_USER_RECAP_MAX_CUSTOM_LENGTH);
    assert!(clipped.ends_with('\u{2026}'));
}

/// ts: a closed or expired questionnaire records no answers, even ones the owner had picked
#[test]
fn a_closed_or_expired_questionnaire_records_no_answers_even_ones_the_owner_had_picked() {
    let questions = recap_questions();
    let picked = [option(0, "Blue")];
    let dismissed = build_ask_user_question_recap(&questions[..1], true, false, &picked).unwrap();
    assert_eq!(dismissed.outcome, AskUserRecapOutcome::Dismissed);
    assert_eq!(dismissed.items.iter().map(|i| i.kind).collect::<Vec<_>>(), [AskUserRecapKind::Skipped]);

    let expired = build_ask_user_question_recap(&questions[..1], true, true, &picked).unwrap();
    assert_eq!(expired.outcome, AskUserRecapOutcome::Expired);
    assert_eq!(expired.items.iter().map(|i| i.kind).collect::<Vec<_>>(), [AskUserRecapKind::Skipped]);

    // A custom answer with nothing printable cannot produce a recap replay would reject.
    assert_eq!(build_ask_user_question_recap(&questions[..1], false, false, &[custom(0, "\u{0001}\u{0002}")]), None);
}

/// ts: stored recaps are rejected unless every item is well formed
#[test]
fn stored_recaps_are_rejected_unless_every_item_is_well_formed() {
    let item = json!({"question": "Which colour?", "header": "Colour", "kind": "option", "answers": ["Blue"]});
    let valid = json!({"version": 1, "outcome": "answered", "items": [item.clone()]});
    assert!(parse_ask_user_question_recap(&valid).is_some());
    let with = |key: &str, value: Value| {
        let mut out = valid.clone();
        out.as_object_mut().unwrap().insert(key, value);
        out
    };
    let item_with = |key: &str, value: Value| {
        let mut out = item.clone();
        out.as_object_mut().unwrap().insert(key, value);
        out
    };
    let item_kind = |kind: &str, answers: Value| {
        let mut out = item_with("kind", json!(kind));
        out.as_object_mut().unwrap().insert("answers", answers);
        out
    };
    let mut skipped_with_answer = item.clone();
    skipped_with_answer.as_object_mut().unwrap().insert("kind", json!("skipped"));
    for invalid in [
        with("version", json!(2)),
        with("outcome", json!("pending")),
        with("items", json!([])),
        with("items", json!([item.clone(), item.clone(), item.clone(), item.clone(), item.clone()])),
        with("outcome", json!("dismissed")),
        with("items", json!([item_with("answers", json!([]))])),
        with("items", json!([item_with("answers", json!(["Blue", "Red"]))])),
        with("items", json!([item_kind("multi", json!(["S", "S"]))])),
        with("items", json!([skipped_with_answer])),
        with("items", json!([item_kind("custom", json!(["\u{001b}[2Jclear"]))])),
        with("items", json!([item_with("answers", json!(["x".repeat(ASK_USER_MAX_LABEL_LENGTH + 1)]))])),
        with("items", json!([item_with("header", json!(" "))])),
        with("items", json!([item_with("kind", json!("other"))])),
    ] {
        assert_eq!(parse_ask_user_question_recap(&invalid), None, "{invalid:?}");
    }
}

/// ts: an option the agent marks as recommended starts as the answer
#[test]
fn an_option_the_agent_marks_as_recommended_starts_as_the_answer() {
    let label = |text: &str, recommended| (text.to_owned(), recommended);
    let split = |raw: &str| {
        let parsed = parse_recommended_option_label(raw);
        (parsed.text, parsed.recommended)
    };
    assert_eq!(split("Postgres (Recommended)"), label("Postgres", true));
    assert_eq!(split("Postgres(recommended)"), label("Postgres", true));
    // Only a trailing marker counts, and a bare marker is just a label.
    assert_eq!(split("(Recommended) Postgres"), label("(Recommended) Postgres", false));
    assert_eq!(split("(Recommended)"), label("(Recommended)", false));

    let marked_json = json!([
        {"question": "Which database?", "header": "Database", "multiSelect": false,
         "options": [{"label": "SQLite", "description": "s"}, {"label": "Postgres (Recommended)", "description": "p"},
                     {"label": "MySQL (recommended)", "description": "m"}]},
        {"question": "Which sizes?", "header": "Sizes", "multiSelect": true,
         "options": [{"label": "S (Recommended)", "description": "s"}, {"label": "M", "description": "m"},
                     {"label": "L (Recommended)", "description": "l"}]},
        {"question": "Ship it?", "header": "Ship", "multiSelect": false,
         "options": [{"label": "Now", "description": "n"}, {"label": "Later", "description": "l"}]}
    ]);
    let marked = parsed(marked_json.clone());
    let answers: Vec<AskUserQuestionAnswer> = recommended_ask_user_answers(&marked).into_values().collect();
    // A single choice takes the first marked option, a multi-select every one, an unmarked question none.
    assert_eq!(answers, [option(0, "Postgres (Recommended)"), multi(1, &["S (Recommended)", "L (Recommended)"])]);
    // The preselected answers are valid wire answers for the prompt they came from.
    let prompt = parse_ask_user_question_prompt(&json!({
        "version": 1, "promptId": "q-1", "streamId": "s-1", "toolCallId": "tool-1", "questions": marked_json
    }))
    .unwrap();
    let wire: Vec<Value> = answers.iter().map(AskUserQuestionAnswer::to_value).collect();
    let response = parse_ask_user_question_response(
        &json!({"version": 1, "promptId": "q-1", "cancelled": false, "answers": Value::Array(wire)}),
        &prompt,
    )
    .unwrap();
    assert_eq!(response.answers, answers);

    // Two options that read the same once the marker is dropped, or a marked reserved word,
    // are not a valid questionnaire.
    let ship =
        |options: Value| json!([{"question": "Ship it?", "header": "Ship", "multiSelect": false, "options": options}]);
    let twin = ship(json!([{"label": "Now", "description": "n"}, {"label": "Now (Recommended)", "description": "r"}]));
    assert_eq!(parse_ask_user_questions(&twin), None);
    let reserved =
        ship(json!([{"label": "Now", "description": "n"}, {"label": "Other (Recommended)", "description": "o"}]));
    assert_eq!(parse_ask_user_questions(&reserved), None);

    // What the person sees afterwards drops the marker; the model keeps the label it wrote.
    assert!(
        format_late_ask_user_question_follow_up(&marked, &response.answers).unwrap().contains("Answer: Postgres\n")
    );
    assert!(format_ask_user_question_answers(&marked, &response.answers).contains("Answer: Postgres (Recommended)\n"));
    assert_eq!(
        summarize_ask_user_question_response(&marked, response.cancelled, &response.answers),
        "Database: Postgres\nSizes: S, L\nShip: Skipped"
    );
    let recap =
        build_ask_user_question_recap(&marked, response.cancelled, response.timed_out, &response.answers).unwrap();
    assert_eq!(
        recap.items.iter().map(|item| item.answers.clone()).collect::<Vec<_>>(),
        [vec!["Postgres".to_owned()], vec!["S".to_owned(), "L".to_owned()], Vec::new()]
    );
}
