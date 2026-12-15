//! port-of: main/services/approval-gate/approval-analytics.test.ts

use std::sync::{Arc, Mutex};

use aiden_analytics::event::Event;
use aiden_bot_runtime::bot_approval_tallies::{BotApprovalAnswer, BotApprovalSource};
use aiden_bot_runtime::bot_approvals::{
    BotApprovalOffer, BotApprovalRequest, BotApprovalsOptions, create_bot_approvals,
};
use aiden_json::{Value, json};

fn bot_request(wait_id: &str) -> BotApprovalRequest {
    let mut req = BotApprovalRequest::new(
        "bot-1",
        wait_id,
        "call",
        "mail__send_email",
        "Send email to a person",
        &format!("fp-{wait_id}"),
    );
    req.always = Some(BotApprovalOffer { key: "k".to_owned(), count: 3 });
    req
}

fn events_json(events: &[Event]) -> Value {
    Value::Array(
        events
            .iter()
            .map(|event| json!({ "event": event.name().as_str(), "props": Value::Object(event.props()) }))
            .collect(),
    )
}

/// ts: a Bot's Always is counted as the Bot's allow list; an expiry is not the person's answer
#[tokio::test]
async fn a_bots_always_is_counted_as_the_bots_allow_list_an_expiry_is_not_the_persons_answer() {
    let events: Arc<Mutex<Vec<Event>>> = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&events);
    let bridge = create_bot_approvals(
        BotApprovalsOptions::new(|_| Ok(()))
            .with_analytics_reporter(Arc::new(move |event: &Event| captured.lock().unwrap().push(event.clone()))),
    );

    let always_bridge = bridge.clone();
    let always = tokio::spawn(async move { always_bridge.request(bot_request("w1")).await });
    tokio::task::yield_now().await;
    bridge.decide("w1", "allow", Some("always"), Some(BotApprovalSource::Person));
    assert_eq!(always.await.unwrap().unwrap().answer, BotApprovalAnswer::AllowAlways);

    let expired_bridge = bridge.clone();
    let expired = tokio::spawn(async move { expired_bridge.request(bot_request("w2")).await });
    tokio::task::yield_now().await;
    bridge.decide("w2", "deny", None, Some(BotApprovalSource::Expiry));
    assert_eq!(expired.await.unwrap().unwrap().answer, BotApprovalAnswer::Deny);

    let events = events.lock().unwrap();
    assert_eq!(
        events_json(&events),
        json!([
            { "event": "approval_shown", "props": { "kind": "tool", "mode": "bot", "chat": "bot" } },
            { "event": "approval_answered", "props": { "kind": "tool", "mode": "bot", "chat": "bot", "scope": "bot" } },
            { "event": "approval_shown", "props": { "kind": "tool", "mode": "bot", "chat": "bot" } },
        ]),
    );
}
