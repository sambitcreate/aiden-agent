//! port-of: renderer/main/bots/use-bot-access-request-actions.test.tsx

use aiden_feature_bots::access_request_actions::{
    AccessAnswerAttempt, AccessAnswerCall, AccessToastRecorder, BotAccessAnswerResult, BotAccessChoice,
    BotAccessRequestActions, BotPendingAccessRequest,
};

fn card() -> BotPendingAccessRequest {
    BotPendingAccessRequest {
        bot_id: "bot:a".to_owned(),
        wait_id: "attempt-1".to_owned(),
        tool_call_id: "call-1".to_owned(),
        target: "folder".to_owned(),
        label: "Taxes".to_owned(),
        why: "Prepare your return.".to_owned(),
        choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once],
    }
}

/// ts: all copies share in-flight counts by Bot and attempt; old completions cannot unlock a newer answer
#[test]
fn all_copies_share_in_flight_counts_by_bot_and_attempt_old_completions_cannot_unlock_a_newer_answer() {
    let actions = BotAccessRequestActions::new();
    let first = actions.handle("bot:a", Some("attempt-1"));
    let copy = actions.handle("bot:a", Some("attempt-1"));
    let newer = actions.handle("bot:a", Some("attempt-2"));
    let other = actions.handle("bot:b", Some("attempt-1"));
    let mut calls: Vec<AccessAnswerCall> = Vec::new();
    let mut toasts = AccessToastRecorder::default();
    let one: AccessAnswerAttempt = first.answer(&card(), BotAccessChoice::Once);
    calls.push(one.call().clone());
    let two: AccessAnswerAttempt = copy.answer(&card(), BotAccessChoice::Always);
    calls.push(two.call().clone());
    assert!(first.busy());
    assert!(copy.busy());
    assert!(!newer.busy());
    assert!(!other.busy());
    let second_attempt = BotPendingAccessRequest { wait_id: "attempt-2".to_owned(), ..card() };
    let three = newer.answer(&second_attempt, BotAccessChoice::Once);
    calls.push(three.call().clone());
    first.complete(one, Ok(BotAccessAnswerResult { answered: true, saved_for_future: false }), &mut toasts);
    assert!(copy.busy(), "one finishing still leaves the other answer pending");
    copy.complete(two, Ok(BotAccessAnswerResult { answered: true, saved_for_future: false }), &mut toasts);
    assert!(!first.busy());
    assert!(newer.busy(), "the old attempt does not unlock the new one");
    newer.complete(three, Ok(BotAccessAnswerResult { answered: true, saved_for_future: false }), &mut toasts);
    assert!(!newer.busy());
    assert_eq!(
        calls,
        vec![
            AccessAnswerCall {
                bot_id: "bot:a".to_owned(),
                wait_id: "attempt-1".to_owned(),
                choice: BotAccessChoice::Once
            },
            AccessAnswerCall {
                bot_id: "bot:a".to_owned(),
                wait_id: "attempt-1".to_owned(),
                choice: BotAccessChoice::Always
            },
            AccessAnswerCall {
                bot_id: "bot:a".to_owned(),
                wait_id: "attempt-2".to_owned(),
                choice: BotAccessChoice::Once
            },
        ]
    );
}

/// ts: a server refusal toasts its message and unlocks every copy; an expired answer never reports success
#[test]
fn a_server_refusal_toasts_its_message_and_unlocks_every_copy_an_expired_answer_never_reports_success() {
    let actions = BotAccessRequestActions::new();
    let first = actions.handle("bot:a", Some("attempt-1"));
    let copy = actions.handle("bot:a", Some("attempt-1"));
    let mut toasts = AccessToastRecorder::default();
    let attempt = first.answer(&card(), BotAccessChoice::Always);
    first.complete(
        attempt,
        Err("Error invoking remote method 'bots:answerAccessRequest': Error: This Bot's access changed. Ask for access again.".to_owned()),
        &mut toasts,
    );
    assert!(!first.busy());
    assert!(!copy.busy());
    assert_eq!(toasts.errors, vec!["This Bot's access changed. Ask for access again.".to_owned()]);
    let expired = copy.answer(&card(), BotAccessChoice::Once);
    copy.complete(expired, Ok(BotAccessAnswerResult { answered: false, saved_for_future: false }), &mut toasts);
    assert_eq!(
        toasts.errors,
        vec![
            "This Bot's access changed. Ask for access again.".to_owned(),
            "That card was already answered or closed.".to_owned(),
        ]
    );
    assert!(toasts.successes.is_empty(), "an expired answer never reports success");
}

/// ts: a historical Always receipt reports its recorded approval instead of claiming current access
#[test]
fn a_historical_always_receipt_reports_its_recorded_approval_instead_of_claiming_current_access() {
    let actions = BotAccessRequestActions::new();
    let hook = actions.handle("bot:a", Some("attempt-1"));
    let mut toasts = AccessToastRecorder::default();
    let attempt = hook.answer(&card(), BotAccessChoice::Always);
    hook.complete(attempt, Ok(BotAccessAnswerResult { answered: true, saved_for_future: true }), &mut toasts);
    assert_eq!(toasts.successes, vec!["Folder approval recorded.".to_owned()]);
    assert!(toasts.errors.is_empty());
    assert!(!hook.busy());
}
