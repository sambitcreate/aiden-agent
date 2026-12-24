//! App-level revocation test: starts the real server on 127.0.0.1 over TLS, pairs two
//! devices, opens a live SSE stream, revokes one device through `Host::revoke_device`
//! (`revoke_runtime_device`), and verifies that the live SSE stream closes, every
//! authenticated route and the stream endpoint reject the revoked credential with
//! `403 credential_revoked`, and the second device remains active.

use std::time::Duration;

use aiden_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};

use crate::client::Response;
use crate::support::{Served, WORKSPACE_ID, text};

const API: &str = "/api/aiden/v1";

pub async fn pair_device(served: &Served, name: &str) -> (String, String) {
    let (_session, _qr, code) = served.host.begin_pairing(served.port()).unwrap();
    let sealed = served
        .client
        .send("POST", &format!("{API}/pairing/manual-bootstrap"), &[("content-type", "application/json")], Some(b"{}"))
        .await;
    assert_eq!(sealed.status, 200);
    let sealed: aiden_remote_crypto::ManualPairingBootstrap =
        serde_json::from_str(&aiden_json::to_string(&sealed.json())).unwrap();
    let opened = aiden_remote_crypto::open_manual_pairing_bootstrap(&sealed, &code).unwrap();
    let qr = aiden_json::parse(std::str::from_utf8(&opened).unwrap()).unwrap();
    let secret = text(qr.get("bootstrap").unwrap(), "secret");
    let body = aiden_json::to_string(&json!({
        "secret": secret.as_str(),
        "deviceName": name,
        "deviceType": "iphone",
        "clientVersion": "1.0",
    }));
    let paired = served
        .client
        .send(
            "POST",
            &format!("{API}/pairing/exchange"),
            &[("content-type", "application/json")],
            Some(body.as_bytes()),
        )
        .await;
    assert_eq!(paired.status, 200, "{}", String::from_utf8_lossy(&paired.decoded()));
    let json = paired.json();
    (text(&json, "deviceId"), text(&json, "credential"))
}

fn assert_revoked_response(response: &Response, label: &str) {
    assert_eq!(response.status, 403, "{label}: {}", String::from_utf8_lossy(&response.decoded()));
    let body = response.json();
    let err = body.get("error").expect("error object");
    assert_eq!(text(err, "code"), "credential_revoked", "{label}");
    assert_eq!(text(err, "message"), "This device was revoked in Aiden Settings.", "{label}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn revoking_a_paired_device_closes_its_open_sse_stream_and_rejects_every_route() {
    let mut served = Served::start().await;
    let (device_a, cred_a) = pair_device(&served, "Revoked iPhone").await;
    let (_device_b, cred_b) = pair_device(&served, "Active iPhone").await;

    let created = served
        .client
        .post(&format!("{API}/chats"), &cred_a, "rev-chat-create-0001", &json!({"workspaceId": WORKSPACE_ID}))
        .await;
    assert_eq!(created.status, 201);
    let chat_id = text(&created.json(), "id");

    // Start a streamed reply that stays open while we open the SSE stream and revoke device A.
    let controller = served.provider.enqueue_streamed_reply("Keep streaming").unwrap();
    controller.push("Hello");
    let turn = served
        .client
        .post(
            &format!("{API}/chats/{chat_id}/turns"),
            &cred_a,
            "rev-turn-start-00001",
            &json!({"text": "Keep streaming"}),
        )
        .await;
    assert_eq!(turn.status, 202);
    let stream_id = text(&turn.json(), "streamId");

    // Wait until the stream is running before opening the SSE stream.
    for _ in 0..200 {
        let status = served.client.get(&format!("{API}/streams/{stream_id}"), &cred_a, &[]).await;
        if status.status == 200 && text(&status.json(), "state") == "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // Open a raw TLS connection for the SSE stream and read the 200 head + initial chunk.
    let mut sse_tls = served.client.connect().await;
    let req = format!(
        "GET {API}/streams/{stream_id}/events HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\nauthorization: Bearer {cred_a}\r\naiden-protocol-version: 1\r\naccept: text/event-stream\r\n\r\n"
    );
    sse_tls.write_all(req.as_bytes()).await.unwrap();
    sse_tls.flush().await.unwrap();
    let mut reader = BufReader::new(sse_tls);
    let mut status_line = String::new();
    reader.read_line(&mut status_line).await.unwrap();
    assert!(status_line.contains("200"), "SSE status line: {status_line}");
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        if line.trim_end().is_empty() {
            break;
        }
    }
    // Drain at least the initial SSE frame before revoking.
    let mut initial_buf = vec![0u8; 4096];
    let n = tokio::time::timeout(Duration::from_secs(5), reader.read(&mut initial_buf))
        .await
        .expect("initial SSE frame")
        .unwrap();
    assert!(n > 0, "received initial SSE frame");

    // Revoke device A through the host's runtime revocation path.
    assert!(served.host.revoke_device(&device_a).await.unwrap());
    assert!(!served.host.revoke_device(&device_a).await.unwrap(), "second revoke is idempotent");

    // Pushing another delta must not keep the stream alive; the open SSE connection must close.
    controller.push("Post-revocation delta");
    let mut rest = Vec::new();
    let close_result = tokio::time::timeout(Duration::from_secs(5), reader.read_to_end(&mut rest)).await;
    assert!(close_result.is_ok(), "already-open SSE stream must close after device revocation");
    let trailing = String::from_utf8_lossy(&rest);
    assert!(!trailing.contains("Post-revocation delta"), "revoked stream must not receive new deltas: {trailing}");

    // Every authenticated route AND the SSE stream endpoint must reject device A with 403 credential_revoked.
    let get_routes = [
        "/server".to_owned(),
        "/workspaces".to_owned(),
        format!("/workspaces/{WORKSPACE_ID}"),
        "/models".to_owned(),
        "/usage?range=30d".to_owned(),
        "/chats".to_owned(),
        "/chat-summaries".to_owned(),
        format!("/chats/{chat_id}"),
        format!("/chats/{chat_id}/messages"),
        format!("/streams/{stream_id}"),
        format!("/streams/{stream_id}/events"),
        format!("/streams/{stream_id}/approval"),
    ];
    for route in &get_routes {
        let res = served.client.get(&format!("{API}{route}"), &cred_a, &[]).await;
        assert_revoked_response(&res, route);
    }

    let post_routes: Vec<(&str, String, Value)> = vec![
        ("PATCH", "/device/identity".to_owned(), json!({"name": "New Name"})),
        ("POST", "/device/capabilities".to_owned(), json!({"accepts": ["stream:snapshot-reasons"]})),
        ("POST", "/chats".to_owned(), json!({"workspaceId": WORKSPACE_ID})),
        ("POST", format!("/chats/{chat_id}/turns"), json!({"text": "Blocked"})),
        ("POST", format!("/streams/{stream_id}/cancel"), json!({})),
        ("POST", "/approvals/approval-1/respond".to_owned(), json!({"decision": "deny"})),
        ("PATCH", format!("/chats/{chat_id}"), json!({"title": "Blocked"})),
    ];
    let auth_header = format!("Bearer {cred_a}");
    for (idx, (method, route, body)) in post_routes.iter().enumerate() {
        let key = format!("revoked-post-key-{idx:06}");
        let body_text = aiden_json::to_string(body);
        let res = served
            .client
            .send(
                method,
                &format!("{API}{route}"),
                &[
                    ("authorization", auth_header.as_str()),
                    ("aiden-protocol-version", "1"),
                    ("content-type", "application/json"),
                    ("idempotency-key", key.as_str()),
                ],
                Some(body_text.as_bytes()),
            )
            .await;
        assert_revoked_response(&res, &format!("{method} {route}"));
    }

    // Device B remains active.
    let active_server = served.client.get(&format!("{API}/server"), &cred_b, &[]).await;
    assert_eq!(active_server.status, 200);
    let active_chats = served.client.get(&format!("{API}/chats"), &cred_b, &[]).await;
    assert_eq!(active_chats.status, 200);

    // Health remains unauthenticated.
    let health = served.client.send("GET", &format!("{API}/health"), &[], None).await;
    assert_eq!(health.status, 200);

    controller.finish(false);
    served.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn revoking_a_phone_ends_the_inbox_feed_it_heard_changes_on() {
    let mut served = Served::start().await;
    let (phone, credential) = pair_device(&served, "Subscribed iPhone").await;
    let (_other, other_credential) = pair_device(&served, "Other iPhone").await;
    let accepted = served
        .client
        .post(
            &format!("{API}/device/capabilities"),
            &credential,
            "accept-inbox-feed-01",
            &json!({"accepts": ["inbox:events"]}),
        )
        .await;
    assert_eq!(accepted.status, 200, "{}", String::from_utf8_lossy(&accepted.decoded()));
    let feed = served.client.open_sse(&format!("{API}/inbox/events"), &credential).await;
    assert_eq!(feed.status, 200);
    let until = async |what: &str, done: &dyn Fn() -> bool| {
        for _ in 0..200 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("{what}: {}", feed.text());
    };
    until("the feed opens", &|| feed.text().contains("event: ready")).await;

    let created = served
        .client
        .post(&format!("{API}/chats"), &other_credential, "inbox-feed-chat-0001", &json!({"workspaceId": WORKSPACE_ID}))
        .await;
    assert_eq!(created.status, 201);
    until("the new chat is announced", &|| feed.text().contains("\"chats\"")).await;

    assert!(served.host.revoke_device(&phone).await.unwrap());
    until("the feed ends", &|| feed.is_closed()).await;
    served.stop().await;
}
