//! port-of: main/services/aiden-remote-operation-contract.test.ts
//!
//! The canonical Chat fixture section: every Message field a client may receive is validated
//! (attachments, outcome, generation timeline) and the Chat/Bot identity agreement fails closed.
//! The fixture itself is read, never edited.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

use aiden_json::{Object, Value, json};
use aiden_remote_proto::contract::parse_contract_core;

fn fixture() -> Value {
    let text = aiden_testkit::repo_file("protocol/aiden-remote/v1/fixtures/contract.json");
    aiden_json::parse(&text).unwrap()
}

fn chat_mut(fixture: &mut Value) -> &mut Object {
    fixture.as_object_mut().unwrap().get_mut("chat").unwrap().as_object_mut().unwrap()
}

fn message_mut(fixture: &mut Value, index: usize) -> &mut Object {
    chat_mut(fixture).get_mut("messages").unwrap().as_array_mut().unwrap()[index].as_object_mut().unwrap()
}

fn assert_fails(source: &Value, mutate: impl FnOnce(&mut Value), needle: &str) {
    let mut candidate = source.clone();
    mutate(&mut candidate);
    match parse_contract_core(&candidate) {
        Ok(_) => panic!("expected an error containing {needle:?}"),
        Err(error) => assert!(error.message().contains(needle), "{:?} does not contain {needle:?}", error.message()),
    }
}

/// ts: canonical Chat fixtures validate bounded classification and every known Message field
#[test]
fn canonical_chat_fixtures_validate_bounded_classification_and_every_known_message_field() {
    let source = fixture();

    let mut known = source.clone();
    message_mut(&mut known, 0).insert(
        "attachments",
        json!([{ "id": "attachment.fixture", "name": "brief.txt", "mimeType": "text/plain", "kind": "text", "size": 42 }]),
    );
    message_mut(&mut known, 0)
        .insert("outcome", json!({ "status": "failed", "category": "timeout", "attempts": 2, "retryExhausted": true }));
    message_mut(&mut known, 0).insert(
        "timeline",
        json!({
            "version": 3,
            "generationId": "generation.fixture",
            "status": "completed",
            "startedAt": 0,
            "finishedAt": 1,
            "steps": [],
        }),
    );
    chat_mut(&mut known).insert("futureDisplayHint", Value::Bool(true));
    let parsed = parse_contract_core(&known).expect("known Message fields parse");
    let message = &parsed.chat.messages[0];
    assert_eq!(message.attachments.as_ref().unwrap()[0].name, "brief.txt");
    assert_eq!(message.outcome.as_ref().unwrap().category.as_deref(), Some("timeout"));
    assert_eq!(message.outcome.as_ref().unwrap().attempts, Some(2));
    assert_eq!(message.outcome.as_ref().unwrap().retry_exhausted, Some(true));
    assert_eq!(
        message.timeline.as_ref().and_then(|timeline| timeline.get("generationId")).and_then(Value::as_str),
        Some("generation.fixture")
    );
    let serialized = aiden_json::to_value(&parsed.chat).unwrap();
    assert!(!serialized.as_object().unwrap().contains_key("futureDisplayHint"), "unknown chat fields are dropped");

    assert_fails(
        &source,
        |fixture| {
            chat_mut(fixture).remove("botId");
        },
        "Chat response selections or Bot identity do not agree",
    );

    for (field, value, expected) in [
        ("id", Value::from("i".repeat(129)), "Chat response id"),
        ("workspaceId", Value::from("w".repeat(129)), "workspaceId"),
        ("revision", Value::from("r".repeat(129)), "revision"),
        ("title", Value::from("t".repeat(1_025)), "title"),
        ("providerId", Value::from("p".repeat(257)), "providerId"),
        ("modelId", Value::from("m".repeat(513)), "modelId"),
        ("botId", Value::from("../private"), "canonical Bot identifier grammar"),
        ("title", Value::from(42.0), "title"),
    ] {
        assert_fails(
            &source,
            |fixture| {
                chat_mut(fixture).insert(field, value.clone());
            },
            expected,
        );
    }
    assert_fails(
        &source,
        |fixture| {
            chat_mut(fixture).insert("updatedAt", Value::from("2026-08-18T18:00:00.000Z"));
        },
        "updatedAt must not precede createdAt",
    );
    assert_fails(
        &source,
        |fixture| {
            message_mut(fixture, 0).insert("id", Value::from(""));
        },
        "message 0 id",
    );
    for (field, value, expected) in [
        ("attachments", json!({}), "attachments must contain at most 20 items"),
        ("outcome", json!({ "status": "completed" }), "outcome status is invalid"),
        ("timeline", json!({}), "timeline is invalid"),
    ] {
        assert_fails(
            &source,
            |fixture| {
                message_mut(fixture, 0).insert(field, value.clone());
            },
            expected,
        );
    }
    assert_fails(
        &source,
        |fixture| {
            let messages = (0..10_001)
                .map(|_| json!({ "id": "m", "role": "user", "text": "", "createdAt": "2026-01-01T00:00:00Z" }))
                .collect();
            chat_mut(fixture).insert("messages", Value::Array(messages));
        },
        "messages must contain at most 10000 items",
    );
    assert_fails(
        &source,
        |fixture| {
            let text = "x".repeat(200_000);
            let messages = (0..6)
                .map(|index| {
                    json!({
                        "id": format!("message_{index}"),
                        "role": "user",
                        "text": text,
                        "createdAt": "2026-01-01T00:00:00Z",
                    })
                })
                .collect();
            chat_mut(fixture).insert("messages", Value::Array(messages));
        },
        "exceeds the 1 MiB JSON response ceiling",
    );
}
