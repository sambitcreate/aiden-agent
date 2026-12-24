//! port-of: main/services/bot-runtime/bot-handoffs.test.ts

use aiden_bot_runtime::bot_handoffs::{
    BotHandoffAnswerOutcome, BotHandoffRequest, answer_outcome_str, create_bot_handoffs,
};
use aiden_bot_runtime::contracts::{
    BotHandoffKind, BotHandoffOutcome, BotHandoffRule, BotHandoffSource, HandoffOpenUrl,
};
use aiden_bot_runtime::error::BotSignal;
use serde_json::{Value, json};

fn request(overrides: impl FnOnce(&mut BotHandoffRequest)) -> BotHandoffRequest {
    let mut value = BotHandoffRequest {
        bot_id: "bot:ada".to_owned(),
        wait_id: "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c".to_owned(),
        tool_call_id: "call-1".to_owned(),
        kind: BotHandoffKind::Action,
        action: "Enter the 2FA code for your bank".to_owned(),
        why: None,
        open: None,
        origin: None,
        target: None,
        source: BotHandoffSource::Tool,
        rule: None,
        browser_target: None,
        signal: None,
    };
    overrides(&mut value);
    value
}

fn outcome(value: BotHandoffAnswerOutcome) -> &'static str {
    answer_outcome_str(value)
}

/// ts: the first valid answer settles the card; a second answer, another Bot's or a missing wait is refused
#[tokio::test]
async fn the_first_valid_answer_settles_the_card_a_second_answer_another_bots_or_a_missing_wait_is_refused() {
    let handoffs = create_bot_handoffs();
    let settled =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, Option<(BotHandoffOutcome, Option<String>)>)>::new()));
    let sink = std::sync::Arc::clone(&settled);
    let _listener = handoffs.on_settled(move |prompt, answer| {
        sink.lock()
            .unwrap()
            .push((prompt.wait_id.clone(), answer.as_ref().map(|answer| (answer.outcome, answer.note.clone()))));
    });
    let asked = handoffs.request(request(|value| {
        value.why = Some("Only you get the code.".to_owned());
        value.open = Some(HandoffOpenUrl { url: "https://bank.example/2fa".to_owned() });
    }));

    let pending = handoffs.pending(Some("bot:ada"));
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].wait_id, "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c");
    assert_eq!(pending[0].tool_call_id, "call-1");
    assert_eq!(pending[0].kind, BotHandoffKind::Action);
    assert_eq!(pending[0].action, "Enter the 2FA code for your bank");
    assert_eq!(pending[0].why.as_deref(), Some("Only you get the code."));
    assert_eq!(pending[0].open.as_ref().map(|open| open.url.as_str()), Some("https://bank.example/2fa"));
    assert_eq!(pending[0].source, BotHandoffSource::Tool);
    assert_eq!(
        handoffs.get("bot:ada", "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c").unwrap().action,
        "Enter the 2FA code for your bank"
    );
    assert!(handoffs.get("bot:other", "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c").is_none());
    assert!(!pending[0].to_value().to_string().contains("signal"));

    assert_eq!(
        outcome(handoffs.answer("bot:other", "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c", &json!({ "outcome": "done" }))),
        "not_waiting"
    );
    assert_eq!(outcome(handoffs.answer("bot:ada", "no-such-wait", &json!({ "outcome": "done" }))), "not_waiting");
    let first = handoffs.answer(
        "bot:ada",
        "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c",
        &json!({ "outcome": "done", "note": " Code entered. " }),
    );
    let second = handoffs.answer("bot:ada", "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c", &json!({ "outcome": "skipped" }));
    assert_eq!([outcome(first), outcome(second)], ["answered", "not_waiting"]);
    let answer = asked.await.unwrap();
    assert_eq!(answer.outcome, BotHandoffOutcome::Done);
    assert_eq!(answer.note.as_deref(), Some("Code entered."));
    assert!(handoffs.pending(None).is_empty());
    assert_eq!(
        *settled.lock().unwrap(),
        vec![(
            "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c".to_owned(),
            Some((BotHandoffOutcome::Done, Some("Code entered.".to_owned())))
        )]
    );
}

/// ts: an answer that is not Done or Skip keeps the card waiting
#[tokio::test]
async fn an_answer_that_is_not_done_or_skip_keeps_the_card_waiting() {
    let handoffs = create_bot_handoffs();
    let asked = handoffs.request(request(|_| {}));
    let wait = "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c";
    for value in [
        json!({ "outcome": "allow" }),
        json!({ "outcome": "done", "note": "" }),
        json!({ "outcome": "done", "extra": 1 }),
        Value::String("done".to_owned()),
        Value::Null,
    ] {
        assert_eq!(outcome(handoffs.answer("bot:ada", wait, &value)), "invalid", "{value}");
    }
    assert_eq!(handoffs.pending(None).len(), 1);
    assert_eq!(outcome(handoffs.answer("bot:ada", wait, &json!({ "outcome": "skipped" }))), "answered");
    let answer = asked.await.unwrap();
    assert_eq!(answer.outcome, BotHandoffOutcome::Skipped);
    assert_eq!(answer.note, None);
}

/// ts: a password-or-code card takes no note: whatever is typed with the answer would reach the Bot
#[tokio::test]
async fn a_password_or_code_card_takes_no_note_whatever_is_typed_with_the_answer_would_reach_the_bot() {
    let handoffs = create_bot_handoffs();
    let credentials = handoffs.request(request(|value| {
        value.action = "Enter a password or 2FA code, or change account security".to_owned();
        value.source = BotHandoffSource::Rule;
        value.rule = Some(BotHandoffRule {
            id: "locked.credentials".to_owned(),
            label: "Enter a password or 2FA code, or change account security".to_owned(),
        });
    }));
    let wait = "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c";
    for status in ["done", "skipped"] {
        assert_eq!(
            outcome(handoffs.answer("bot:ada", wait, &json!({ "outcome": status, "note": "481 516" }))),
            "invalid",
            "{status}"
        );
    }
    assert_eq!(handoffs.pending(None).len(), 1);
    assert_eq!(outcome(handoffs.answer("bot:ada", wait, &json!({ "outcome": "done" }))), "answered");
    let answer = credentials.await.unwrap();
    assert_eq!(answer.outcome, BotHandoffOutcome::Done);
    assert_eq!(answer.note, None);

    let payment = handoffs.request(request(|value| {
        value.source = BotHandoffSource::Rule;
        value.rule = Some(BotHandoffRule {
            id: "locked.money".to_owned(),
            label: "Move money or enter card details".to_owned(),
        });
        value.action = "Move money or enter card details".to_owned();
    }));
    assert_eq!(
        outcome(handoffs.answer("bot:ada", wait, &json!({ "outcome": "done", "note": "Paid, reference 4471." }))),
        "answered"
    );
    let answer = payment.await.unwrap();
    assert_eq!(answer.outcome, BotHandoffOutcome::Done);
    assert_eq!(answer.note.as_deref(), Some("Paid, reference 4471."));
}

/// ts: Stop withdraws the card: the wait rejects with the abort reason and a late answer records nothing
#[tokio::test]
async fn stop_withdraws_the_card_the_wait_rejects_with_the_abort_reason_and_a_late_answer_records_nothing() {
    let handoffs = create_bot_handoffs();
    let settled = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Option<(BotHandoffOutcome, Option<String>)>>::new()));
    let sink = std::sync::Arc::clone(&settled);
    let _listener = handoffs.on_settled(move |_, answer| {
        sink.lock().unwrap().push(answer.as_ref().map(|answer| (answer.outcome, answer.note.clone())));
    });
    let controller = BotSignal::new();
    let asked = handoffs.request(request(|value| value.signal = Some(controller.clone())));
    controller.abort("stopped by the person");
    let error = asked.await.unwrap_err();
    assert_eq!(error.message(), "stopped by the person");
    assert!(handoffs.pending(None).is_empty());
    assert_eq!(
        outcome(handoffs.answer("bot:ada", "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c", &json!({ "outcome": "done" }))),
        "not_waiting"
    );
    assert_eq!(*settled.lock().unwrap(), vec![None]);

    let already = BotSignal::new();
    already.abort("stopped");
    let refused = handoffs.request(request(|value| {
        value.wait_id = "w-2".to_owned();
        value.signal = Some(already.clone());
    }));
    assert!(refused.await.is_err());
    assert!(handoffs.pending(None).is_empty());
    assert_eq!(settled.lock().unwrap().len(), 1);
}

/// ts: asking again under the same wait id withdraws the stale card, and only the new one can be answered
#[tokio::test]
async fn asking_again_under_the_same_wait_id_withdraws_the_stale_card_and_only_the_new_one_can_be_answered() {
    let handoffs = create_bot_handoffs();
    let settled = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Option<BotHandoffOutcome>>::new()));
    let sink = std::sync::Arc::clone(&settled);
    let _listener = handoffs.on_settled(move |_, answer| {
        sink.lock().unwrap().push(answer.as_ref().map(|answer| answer.outcome));
    });
    let stale = handoffs.request(request(|value| value.tool_call_id = "call-old".to_owned()));
    let fresh = handoffs.request(request(|value| value.tool_call_id = "call-new".to_owned()));
    assert!(stale.await.unwrap_err().message().contains("asked again"));
    assert_eq!(
        handoffs.pending(Some("bot:ada")).iter().map(|prompt| prompt.tool_call_id.as_str()).collect::<Vec<_>>(),
        vec!["call-new"]
    );
    assert_eq!(
        outcome(handoffs.answer("bot:ada", "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c", &json!({ "outcome": "done" }))),
        "answered"
    );
    assert_eq!(fresh.await.unwrap().outcome, BotHandoffOutcome::Done);
    assert_eq!(*settled.lock().unwrap(), vec![None, Some(BotHandoffOutcome::Done)]);
}

/// ts: cards are listed oldest first per Bot, and a listener that throws changes nothing
#[tokio::test]
async fn cards_are_listed_oldest_first_per_bot_and_a_listener_that_throws_changes_nothing() {
    let handoffs = create_bot_handoffs();
    let changes = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    handoffs.on_change(|_| panic!("a broken listener"));
    let sink = std::sync::Arc::clone(&changes);
    let stop = handoffs.on_change(move |bot_id| sink.lock().unwrap().push(bot_id.to_owned()));
    handoffs.on_settled(|_, _| panic!("another broken listener"));
    let first = handoffs.request(request(|value| value.wait_id = "w-1".to_owned()));
    let other = handoffs.request(request(|value| {
        value.bot_id = "bot:bea".to_owned();
        value.wait_id = "w-2".to_owned();
    }));
    let second = handoffs.request(request(|value| {
        value.wait_id = "w-3".to_owned();
        value.rule = Some(BotHandoffRule { id: "money".to_owned(), label: "Move money".to_owned() });
        value.source = BotHandoffSource::Rule;
    }));
    assert_eq!(
        handoffs.pending(Some("bot:ada")).iter().map(|prompt| prompt.wait_id.as_str()).collect::<Vec<_>>(),
        vec!["w-1", "w-3"]
    );
    assert_eq!(handoffs.pending(Some("bot:ada"))[1].rule.as_ref().unwrap().id, "money");
    assert_eq!(handoffs.pending(None).len(), 3);
    assert_eq!(*changes.lock().unwrap(), vec!["bot:ada", "bot:bea", "bot:ada"]);

    assert_eq!(outcome(handoffs.answer("bot:ada", "w-1", &json!({ "outcome": "done" }))), "answered");
    assert_eq!(first.await.unwrap().outcome, BotHandoffOutcome::Done);
    stop.call();
    handoffs.answer("bot:bea", "w-2", &json!({ "outcome": "skipped" }));
    handoffs.answer("bot:ada", "w-3", &json!({ "outcome": "skipped" }));
    let _ = tokio::join!(other, second);
    assert_eq!(*changes.lock().unwrap(), vec!["bot:ada", "bot:bea", "bot:ada", "bot:ada"]);
}

/// Quitting: a listener that holds the hand-offs does not keep them, or itself, alive.
#[test]
fn closing_lets_go_of_listeners_that_hold_the_hand_offs() {
    let handoffs = create_bot_handoffs();
    let held = std::sync::Arc::new(handoffs.clone());
    let (changed, settled) = (std::sync::Arc::clone(&held), std::sync::Arc::clone(&held));
    let change = handoffs.on_change(move |bot_id| drop(changed.pending(Some(bot_id))));
    let ended = handoffs.on_settled(move |prompt, _| drop(settled.pending(Some(&prompt.bot_id))));
    assert_eq!(std::sync::Arc::strong_count(&held), 3);

    handoffs.close();
    drop((change, ended));
    assert_eq!(std::sync::Arc::strong_count(&held), 1);
}
