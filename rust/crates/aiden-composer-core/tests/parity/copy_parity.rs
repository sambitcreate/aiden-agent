//! Copy parity: the composer strings the Rust port shows match the shipped TS modules. The golden
//! is `rust/parity/fixtures/transcript-core/copy.json`, written by
//! `rust/tools/ts-fixtures/transcript-core/copy.mjs` (`cargo xtask parity fixtures transcript-core`).

use aiden_composer_core::ask_user_question::{
    format_ask_user_question_answers, format_late_ask_user_question_follow_up, parse_ask_user_question_prompt,
    parse_ask_user_question_response, summarize_ask_user_question_response,
};
use aiden_composer_core::attach::COMPOSER_IMAGE_UNAVAILABLE;
use aiden_composer_core::placeholder::{
    BACKGROUND_RESPONSE_COMPOSER_PLACEHOLDER, BACKGROUND_RESPONSE_READINESS_MESSAGE,
    DENIED_APPROVAL_COMPOSER_PLACEHOLDER, FOLLOW_UP_COMPOSER_PLACEHOLDER, NEW_CHAT_COMPOSER_PLACEHOLDERS,
    PENDING_COMPOSER_PLACEHOLDER, READINESS_COMPOSER_PLACEHOLDER, UNAVAILABLE_COMPOSER_PLACEHOLDER,
};
use aiden_composer_core::queue::{
    ChatMessageQueue, QueueError, QueuedChatMessage, RunInputRejectionReason, committed_run_input_notice,
    late_steer_queued_notice, steer_rejection_message,
};
use aiden_json::Value;
use pretty_assertions::assert_eq;

fn fixture() -> Value {
    let text = aiden_testkit::repo_file("rust/parity/fixtures/transcript-core/copy.json");
    aiden_json::parse(&text).expect("copy.json parses")
}

fn text<'a>(value: &'a Value, path: &[&str]) -> &'a str {
    let mut at = value;
    for key in path {
        at = at.get(key).unwrap_or_else(|| panic!("copy.json has no {}", path.join(".")));
    }
    at.as_str().unwrap_or_else(|| panic!("copy.json {} is not a string", path.join(".")))
}

fn reason(value: &Value) -> Option<RunInputRejectionReason> {
    match value {
        Value::Null => None,
        other => Some(aiden_json::from_value(other.clone()).expect("known rejection reason")),
    }
}

#[test]
fn composer_placeholders_match_ts() {
    let copy = fixture();
    let new_chat: Vec<&str> = copy
        .get("placeholder")
        .and_then(|p| p.get("newChat"))
        .and_then(Value::as_array)
        .expect("newChat list")
        .iter()
        .map(|item| item.as_str().expect("placeholder string"))
        .collect();
    assert_eq!(new_chat, NEW_CHAT_COMPOSER_PLACEHOLDERS.to_vec());
    for (key, rust) in [
        ("followUp", FOLLOW_UP_COMPOSER_PLACEHOLDER),
        ("deniedApproval", DENIED_APPROVAL_COMPOSER_PLACEHOLDER),
        ("unavailable", UNAVAILABLE_COMPOSER_PLACEHOLDER),
        ("backgroundResponseReadiness", BACKGROUND_RESPONSE_READINESS_MESSAGE),
        ("backgroundResponse", BACKGROUND_RESPONSE_COMPOSER_PLACEHOLDER),
        ("readiness", READINESS_COMPOSER_PLACEHOLDER),
        ("pending", PENDING_COMPOSER_PLACEHOLDER),
    ] {
        assert_eq!(rust, text(&copy, &["placeholder", key]), "placeholder.{key}");
    }
    assert_eq!(COMPOSER_IMAGE_UNAVAILABLE, text(&copy, &["composerImageUnavailable"]));
}

#[test]
fn queue_errors_match_ts() {
    let copy = fixture();
    let empty = ChatMessageQueue::default().add(QueuedChatMessage::text("a", "  ")).unwrap_err();
    assert_eq!(empty, QueueError::Empty);
    assert_eq!(empty.to_string(), text(&copy, &["queueErrors", "empty"]));

    let large = ChatMessageQueue::default().add(QueuedChatMessage::text("a", "x".repeat(1024 * 1024 + 1))).unwrap_err();
    assert_eq!(large, QueueError::TextTooLarge);
    assert_eq!(large.to_string(), text(&copy, &["queueErrors", "textTooLarge"]));

    let mut full = ChatMessageQueue::default();
    for index in 0..20 {
        full.add(QueuedChatMessage::text(format!("m{index}"), "hi")).unwrap();
    }
    let too_many = full.add(QueuedChatMessage::text("m20", "one more")).unwrap_err();
    assert_eq!(too_many, QueueError::TooManyMessages);
    assert_eq!(too_many.to_string(), text(&copy, &["queueErrors", "tooManyMessages"]));
}

#[test]
fn run_input_receipts_match_ts() {
    let copy = fixture();
    let run_input = copy.get("runInput").expect("runInput");
    for (key, render) in [
        ("steerRejection", steer_rejection_message as fn(Option<RunInputRejectionReason>) -> &'static str),
        ("committedNotice", committed_run_input_notice),
    ] {
        let cases = run_input.get(key).and_then(Value::as_array).expect("receipt cases");
        assert_eq!(cases.len(), 5, "{key} covers every reason and none");
        for case in cases {
            let reason = reason(case.get("reason").expect("reason"));
            assert_eq!(render(reason), case.get("text").and_then(Value::as_str).expect("text"), "{key} {reason:?}");
        }
    }
    assert_eq!(late_steer_queued_notice(true), text(&copy, &["runInput", "lateSteerQueued", "paused"]));
    assert_eq!(late_steer_queued_notice(false), text(&copy, &["runInput", "lateSteerQueued", "running"]));
}

#[test]
fn ask_user_question_summaries_match_ts() {
    let copy = fixture();
    let ask = copy.get("askUser").expect("askUser");
    let prompt = parse_ask_user_question_prompt(ask.get("prompt").expect("prompt")).expect("prompt parses");
    let cases = ask.get("cases").and_then(Value::as_array).expect("cases");
    assert!(!cases.is_empty());
    for case in cases {
        let name = case.get("name").and_then(Value::as_str).expect("name");
        let response = parse_ask_user_question_response(case.get("response").expect("response"), &prompt)
            .expect("response parses");
        assert_eq!(
            summarize_ask_user_question_response(&prompt.questions, response.cancelled, &response.answers),
            text(case, &["summary"]),
            "{name} summary"
        );
        assert_eq!(
            format_ask_user_question_answers(&prompt.questions, &response.answers),
            text(case, &["formatted"]),
            "{name} formatted"
        );
        let late = case.get("lateFollowUp").and_then(Value::as_str);
        assert_eq!(
            format_late_ask_user_question_follow_up(&prompt.questions, &response.answers).as_deref(),
            late,
            "{name} late follow-up"
        );
    }
}
