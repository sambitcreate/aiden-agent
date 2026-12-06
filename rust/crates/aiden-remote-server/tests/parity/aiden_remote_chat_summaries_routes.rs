//! port-of: main/services/aiden-remote-chat-summaries.test.ts
//!
//! The summary query and read-report routes over the in-process router.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly")]

use aiden_json::{Value, json};

use crate::support::{App, Options};

fn json_body(reply: &aiden_remote_server::http::Reply) -> Value {
    reply.json().unwrap_or(Value::Null)
}

/// ts: read reports require chat:read, validate the body, and advertise only when wired
#[tokio::test]
async fn read_reports_require_chat_read_validate_the_body_and_advertise_only_when_wired() {
    let app = App::new(Options {
        capabilities: vec!["chat:read", "server:read"],
        device_type: aiden_remote_host::state::DeviceType::Mac,
        read_markers: true,
        ..Options::default()
    })
    .await;
    let path = format!("/chats/{}/read", app.chat_id);
    let post = |body: Value| App::authed("POST", &path).json(&body);
    assert_eq!(app.send(post(json!({"throughMessageId": "message-user-1"}))).await.status, 204);
    assert_eq!(app.send(post(json!({}))).await.status, 204);
    for body in [json!({"throughMessageId": "../x"}), json!({"throughMessageId": 1}), json!({"other": true}), json!([])]
    {
        let reply = app.send(post(body)).await;
        assert_eq!(reply.status, 400);
    }
    assert_eq!(app.send(App::authed("POST", "/chats/chat-missing/read").json(&json!({}))).await.status, 404);
    // A read-only grant is enough; a device without it is refused.
    let reader =
        App::new(Options { capabilities: vec!["server:read"], read_markers: true, ..Options::default() }).await;
    assert_eq!(
        reader.send(App::authed("POST", &format!("/chats/{}/read", reader.chat_id)).json(&json!({}))).await.status,
        403
    );
    let server = json_body(&app.get("/server").await);
    let features: Vec<&str> =
        server.get("features").and_then(Value::as_array).unwrap().iter().filter_map(Value::as_str).collect();
    assert!(features.contains(&"chat-read-state-v1"), "{features:?}");
}

/// ts: summary query enforces chat:read, defaults, and hard bounds over HTTP
#[tokio::test]
async fn summary_query_enforces_chat_read_defaults_and_hard_bounds_over_http() {
    let app = App::new(Options { capabilities: vec!["chat:read", "server:read"], ..Options::default() }).await;
    let unauthorized = App::anon("GET", "/chat-summaries").header("aiden-protocol-version", "1");
    assert_eq!(app.send(unauthorized).await.status, 401);
    let valid = app.get("/chat-summaries").await;
    assert_eq!(valid.status, 200);
    let summaries = json_body(&valid).get("summaries").and_then(Value::as_array).cloned().unwrap();
    assert!(!summaries.is_empty());
    for query in ["limit=0", "limit=-1", "limit=1.5", "limit=201", "limit=1&limit=2", "extra=1"] {
        assert_eq!(app.get(&format!("/chat-summaries?{query}")).await.status, 400, "{query}");
    }
    assert_eq!(app.get("/chat-summaries?limit=200").await.status, 200);
    let server = json_body(&app.get("/server").await);
    let features: Vec<&str> =
        server.get("features").and_then(Value::as_array).unwrap().iter().filter_map(Value::as_str).collect();
    assert_eq!(
        features,
        ["chat-summaries-v1", "chat-messages-window-v1", "chat-messages-window-metadata-v1", "chat-visuals-v1"]
    );
}

async fn post(app: &App, chat_id: &str, body: Value, key: Option<&str>) -> aiden_remote_server::http::Reply {
    let mut request = App::authed("POST", &format!("/chats/{chat_id}/triage")).json(&body);
    if let Some(key) = key {
        request = request.header("idempotency-key", key);
    }
    app.send(request).await
}

/// ts: triage writes need chat:write and an Idempotency-Key, replay, and refuse a stale ifRevision
#[tokio::test]
async fn triage_writes_need_chat_write_and_an_idempotency_key_replay_and_refuse_a_stale_if_revision() {
    use std::sync::Arc;

    use aiden_remote_host::state::DeviceType;

    let directory = tempfile::tempdir().unwrap();
    let clock = Arc::new(aiden_core::FakeClock::new(1_793_613_600_000)); // 2026-11-02T10:00:00.000Z
    let triage = Arc::new(aiden_chats::ChatTriageStore::new(directory.path(), Some(clock.clone()), None));
    let app_for = |capabilities: Vec<&'static str>, device_type: DeviceType| {
        App::new(Options { capabilities, device_type, triage: Some(triage.clone()), ..Options::default() })
    };
    let writer = app_for(vec!["chat:read", "chat:write", "server:read"], DeviceType::Mac).await;
    let reader = app_for(vec!["chat:read", "server:read"], DeviceType::Mac).await;
    let phone = app_for(vec!["chat:read", "chat:write", "server:read"], DeviceType::Iphone).await;
    let bot_chat = writer
        .store
        .create(aiden_chats::store::NewChat { bot_id: Some("bot-1".to_owned()), ..Default::default() })
        .unwrap();
    let bot_chat = bot_chat.get("id").and_then(Value::as_str).unwrap().to_owned();
    let chat = writer.chat_id.clone();
    assert_eq!(reader.chat_id, chat);
    assert_eq!(phone.chat_id, chat);
    let snoozed = post(
        &writer,
        &chat,
        json!({"snoozeUntil": "2026-11-02T18:00:00+00:00", "ifRevision": 0}),
        Some("triage-key-0000001"),
    )
    .await;
    assert_eq!(snoozed.status, 200);
    assert_eq!(
        json_body(&snoozed),
        json!({
            "chatId": chat.as_str(),
            "revision": 1,
            "updatedAt": "2026-11-02T10:00:00.000Z",
            "snoozedUntil": "2026-11-02T18:00:00.000Z",
        })
    );

    // The same key replays the first answer instead of writing again.
    clock.advance(60_000);
    let replay = post(
        &writer,
        &chat,
        json!({"snoozeUntil": "2026-11-02T18:00:00+00:00", "ifRevision": 0}),
        Some("triage-key-0000001"),
    )
    .await;
    assert_eq!(replay.status, 200);
    assert_eq!(json_body(&replay).get("revision").and_then(Value::as_f64), Some(1.0));
    assert_eq!(triage.get(&chat).unwrap().map(|entry| entry.revision), Some(1.0));

    // An Undo built on an older revision is refused with the current one.
    assert_eq!(post(&writer, &chat, json!({"done": true}), Some("triage-key-0000002")).await.status, 200);
    let stale = post(&writer, &chat, json!({"snoozeUntil": null, "ifRevision": 1}), Some("triage-key-0000003")).await;
    assert_eq!(stale.status, 409);
    let conflict = json_body(&stale);
    let error = conflict.get("error").unwrap();
    assert_eq!(error.get("code").and_then(Value::as_str), Some("revision_conflict"));
    assert_eq!(error.get("details").and_then(|d| d.get("currentRevision")).and_then(Value::as_str), Some("2"));
    assert_eq!(triage.get(&chat).unwrap().and_then(|entry| entry.snoozed_until), Some(1_793_642_400_000.0));

    // Writing needs chat:write and a key; the body is closed and bounded.
    assert_eq!(post(&reader, &chat, json!({"pinned": true}), Some("triage-key-0000004")).await.status, 403);
    assert_eq!(post(&writer, &chat, json!({"pinned": true}), None).await.status, 400);
    for body in [
        json!({}),
        json!({"pinned": "yes"}),
        json!({"snoozeUntil": "tomorrow"}),
        json!({"done": true, "archived": true}),
        json!({"done": true, "ifRevision": -1}),
        json!([]),
    ] {
        assert_eq!(post(&writer, &chat, body.clone(), Some("triage-key-0000005")).await.status, 400, "{body:?}");
    }
    assert_eq!(
        post(&writer, &chat, json!({"snoozeUntil": "2028-11-02T18:00:00Z"}), Some("triage-key-0000006")).await.status,
        400
    );
    assert_eq!(post(&writer, "chat-missing", json!({"done": true}), Some("triage-key-0000007")).await.status, 404);
    assert_eq!(post(&writer, &bot_chat, json!({"done": true}), Some("triage-key-0000008")).await.status, 404);
    assert_eq!(triage.get(&chat).unwrap().and_then(|entry| entry.pinned_at), None);

    let features = |server: Value| -> Vec<String> {
        server
            .get("features")
            .and_then(Value::as_array)
            .map(|list| list.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default()
    };
    let writer_features = features(json_body(&writer.get("/server").await));
    let phone_features = features(json_body(&phone.get("/server").await));
    assert!(writer_features.iter().any(|f| f == "chat-triage-v1"));
    assert!(phone_features.iter().any(|f| f == "chat-triage-v1"), "phones triage under chat:write (revision 52)");
    let from_phone = post(&phone, &chat, json!({"done": true}), Some("triage-key-0000009")).await;
    assert_eq!(from_phone.status, 200);
    assert!(triage.get(&chat).unwrap().and_then(|entry| entry.done_at).is_some());
    assert!(writer_features.iter().any(|f| f == "inbox-signals-v1"));
    assert!(!phone_features.iter().any(|f| f == "inbox-signals-v1"), "phones decode the fields without the token");
}
