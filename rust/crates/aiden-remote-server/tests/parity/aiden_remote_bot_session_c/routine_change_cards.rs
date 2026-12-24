//! rust-only (`docs/bot-routines.md`): a card that changes a routine stays on the computer its Bot
//! lives on. The Remote contract has no field for what the routine does now, so a phone would show
//! it as a card that adds a second routine.

use std::collections::HashMap;

use aiden_json::Value;
use aiden_remote_server::bots::session::{AudienceOptions, BotSessionState};
use serde_json::json;

use crate::aiden_remote_bot_session_support::*;

#[tokio::test]
async fn a_routine_change_card_is_not_sent_to_a_paired_device() {
    let added = "11111111-1111-4111-8111-111111111111";
    let mut change = proposal_entry(
        3,
        "22222222-2222-4222-8222-222222222222",
        "Morning review",
        "Review the new feed.",
        "Every day at 9:00 AM",
    );
    change["data"]["change"] = json!({
        "routineId": "33333333-3333-4333-8333-333333333333",
        "name": "Morning review",
        "prompt": "Review the morning updates.",
        "schedule": { "kind": "daily", "time": "09:00" },
        "timezone": "UTC",
        "label": "Every day at 9:00 AM",
    });
    let card = change["data"].as_object_mut().unwrap();
    let time = ["schedule", "timezone"].map(|key| (key.to_owned(), card.remove(key).unwrap()));
    card.insert("changeTo".to_owned(), time.into_iter().collect());
    let entries = vec![
        user(1, "Fix the failing routine"),
        proposal_entry(2, added, "Report", "Read the report.", "Every day at 8:00 AM"),
        change,
    ];
    let fake = fake_runtime(BotSessionState::Idle);
    let runtime = runtime_variant(&fake, Some(TestConversation::new(entries, HashMap::new())), |_| {});
    let service = session_service(runtime);
    let session = service.session(BOT_ID, AudienceOptions { cards: true, ..AudienceOptions::default() }).await.unwrap();

    let entries = session.get("entries").and_then(Value::as_array).expect("entries");
    let proposals: Vec<&str> =
        entries.iter().filter_map(|entry| entry.get("proposalId").and_then(Value::as_str)).collect();
    assert_eq!(proposals, [added]);
    assert!(!format!("{session:?}").contains("Review the morning updates."), "the old prompt stays here too");
    service.close().await;
}
