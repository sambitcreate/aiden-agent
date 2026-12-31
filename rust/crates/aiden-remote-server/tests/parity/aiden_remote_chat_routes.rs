//! The v0.2 remote chat routes over the in-process router: `PATCH /chats/{id}` rename,
//! `POST /chats/{id}/read`, `GET /chats/{id}/attachments/{id}/content`,
//! `POST /streams/{id}/inputs` and the summary query. No TS twin in these files; the route
//! semantics come from `main/services/aiden-remote-router.ts` and the API doc.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly")]

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_chat_orchestration::service::RunInputStart;
use aiden_json::{Value, json};

use crate::support::{App, Options};

fn json_body(reply: &aiden_remote_server::http::Reply) -> Value {
    reply.json().unwrap_or(Value::Null)
}

/// `PATCH /chats/{id}` renames only with `If-Match` and the chat's exact revision.
#[tokio::test]
async fn patch_rename_requires_if_match_and_exact_revisions() {
    let app =
        App::new(Options { capabilities: vec!["chat:read", "chat:write", "server:read"], ..Options::default() }).await;
    let path = format!("/chats/{}", app.chat_id);
    let revision = json_body(&app.get(&path).await).get("revision").and_then(Value::as_str).unwrap().to_owned();
    let without = App::authed("PATCH", &path).json(&json!({"title": "Renamed"}));
    assert_eq!(app.send(without).await.status, 400);
    let stale = App::authed("PATCH", &path).header("if-match", "rev_stale").json(&json!({"title": "Renamed"}));
    let reply = app.send(stale).await;
    assert_eq!(reply.status, 409);
    let body = json_body(&reply);
    assert_eq!(body.get("error").and_then(|e| e.get("code")).and_then(Value::as_str), Some("revision_conflict"));
    let renamed = App::authed("PATCH", &path).header("if-match", &revision).json(&json!({"title": "Renamed"}));
    let reply = app.send(renamed).await;
    assert_eq!(reply.status, 200);
    assert_eq!(json_body(&reply).get("title").and_then(Value::as_str), Some("Renamed"));
    // The new revision deletes the chat.
    let revision = json_body(&reply).get("revision").and_then(Value::as_str).unwrap().to_owned();
    let deleted = App::authed("DELETE", &path).header("if-match", &revision);
    assert_eq!(app.send(deleted).await.status, 204);
    assert_eq!(app.get(&path).await.status, 404);
    // Without chat:write the route refuses before touching the store.
    let reader = App::new(Options { capabilities: vec!["chat:read", "server:read"], ..Options::default() }).await;
    let forbidden = App::authed("PATCH", &format!("/chats/{}", reader.chat_id))
        .header("if-match", &revision)
        .json(&json!({"title": "No"}));
    assert_eq!(reader.send(forbidden).await.status, 403);
}

/// `POST /streams/{id}/inputs` admits a steer through the wired admission and replays its key.
#[tokio::test]
async fn stream_inputs_admit_a_steer_and_replay_their_key() {
    let app = App::new(Options {
        capabilities: vec!["chat:read", "chat:write", "server:read"],
        submit_input: true,
        ..Options::default()
    })
    .await;
    let stream_id = app.start_turn("turn-input-key-0001").await;
    let path = format!("/streams/{stream_id}/inputs");
    let post = |key: Option<&str>, body: Value| {
        let mut request = App::authed("POST", &path).json(&body);
        if let Some(key) = key {
            request = request.header("idempotency-key", key);
        }
        request
    };
    let first = app.send(post(Some("stream-input-key-01"), json!({"mode": "steer", "text": "Also check login"}))).await;
    assert_eq!(first.status, 200, "{:?}", json_body(&first));
    let body = json_body(&first);
    assert_eq!(body.get("streamId").and_then(Value::as_str), Some(stream_id.as_str()));
    assert_eq!(body.get("status").and_then(Value::as_str), Some("admitted"));
    assert_eq!(body.get("queue").and_then(Value::as_str), Some("steer"));
    assert_eq!(body.get("committed").and_then(Value::as_bool), Some(true));
    assert!(body.get("messageId").and_then(Value::as_str).is_some());
    let replay =
        app.send(post(Some("stream-input-key-01"), json!({"mode": "steer", "text": "Also check login"}))).await;
    assert_eq!(json_body(&replay), body);
    assert_eq!(app.send(post(None, json!({"mode": "steer", "text": "x"}))).await.status, 400);
    assert_eq!(app.send(post(Some("stream-input-key-02"), json!({"mode": "shout", "text": "x"}))).await.status, 400);
    assert_eq!(app.send(post(Some("stream-input-key-03"), json!({"mode": "queue", "text": ""}))).await.status, 400);
    // A second device's stream id does not exist for this device.
    let other = App::authed("POST", "/streams/stream_other/inputs")
        .header("idempotency-key", "stream-input-key-04")
        .json(&json!({"mode": "queue", "text": "hello"}));
    assert_eq!(app.send(other).await.status, 404);
}

/// A phone's input for a run that is still starting: nothing is recorded for its key while the run may
/// still take the input, and a phone that is removed meanwhile sends nothing.
#[tokio::test]
async fn input_for_a_starting_run_can_be_sent_again_and_ends_with_its_device() {
    let starts = Arc::new(Mutex::new(vec![RunInputStart::Asked(None), RunInputStart::StillStarting]));
    let app = App::new(Options {
        capabilities: vec!["chat:read", "chat:write", "server:read"],
        submit_input: true,
        extend: Some(Box::new(move |extensions| {
            extensions.run_input_start = Some(Arc::new(move |_| {
                let next = starts.lock().unwrap().pop();
                Box::pin(async move {
                    match next {
                        Some(start) => start,
                        None => std::future::pending().await,
                    }
                })
            }));
        })),
        ..Options::default()
    })
    .await;
    let stream_id = app.start_turn("turn-starting-key-01").await;
    let post = || {
        App::authed("POST", &format!("/streams/{stream_id}/inputs"))
            .header("idempotency-key", "stream-starting-key-01")
            .json(&json!({"mode": "steer", "text": "Also check login"}))
    };
    let early = app.send(post()).await;
    let error = json_body(&early).get("error").cloned().unwrap();
    assert_eq!((early.status, error.get("retryable")), (429, Some(&Value::Bool(true))));
    let again = app.send(post()).await;
    assert_eq!(json_body(&again).get("status").and_then(Value::as_str), Some("admitted"));

    let sent = || app.calls.lock().unwrap().iter().filter(|call| call.starts_with("input:")).count();
    let before = sent();
    let (removed, ()) = tokio::join!(app.send(post()), async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        app.devices.blocked.store(true, Ordering::SeqCst);
    });
    assert_eq!((removed.status, sent()), (403, before));
}

/// `GET /chats/{id}/attachments/{id}/content` serves an authenticated image and never text.
#[tokio::test]
async fn attachment_content_serves_an_authenticated_image_and_never_text() {
    const ONE_PIXEL_PNG: &str =
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
    let app = App::new(Options { capabilities: vec!["chat:read", "server:read"], ..Options::default() }).await;
    let image_size = {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.decode(ONE_PIXEL_PNG).unwrap().len()
    };
    app.store
        .append_message(
            &app.chat_id,
            &json!({
                "id": "message-image-1",
                "role": "assistant",
                "content": "Here it is.",
                "createdAt": 2_500.0,
                "attachments": [
                    {"id": "route-image", "name": "Result.png", "mimeType": "image/png", "kind": "image", "size": image_size as f64, "data": ONE_PIXEL_PNG},
                    {"id": "route-text", "name": "notes.md", "mimeType": "text/markdown", "kind": "text", "size": 5.0, "text": "# Hi"},
                ],
            }),
            aiden_chats::store::AppendMeta { auto_title: false, ..Default::default() },
        )
        .unwrap();
    let path = format!("/chats/{}/attachments/route-image/content", app.chat_id);
    let reply = app.get(&path).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("content-type"), Some("image/png"));
    assert_eq!(reply.header("content-security-policy"), Some("default-src 'none'; sandbox"));
    assert_eq!(reply.body_bytes().len(), image_size);
    let text = app.get(&format!("/chats/{}/attachments/route-text/content", app.chat_id)).await;
    assert_eq!(text.status, 404);
    let missing = app.get(&format!("/chats/{}/attachments/missing-image/content", app.chat_id)).await;
    assert_eq!(missing.status, 404);
    let unknown_chat = app.get("/chats/chat-missing/attachments/route-image/content").await;
    assert_eq!(unknown_chat.status, 404);
}
