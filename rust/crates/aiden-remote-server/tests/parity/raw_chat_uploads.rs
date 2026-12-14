//! Rust-only: the chat half of TS `attachments:raw is offered with uploads, and a holder uploads a
//! picture as raw bytes to chats and Bots` (`main/services/aiden-remote-router.test.ts`). That case
//! stays excluded until Bots land in v0.5; the chat route is served now, as TS `rawUploadsWired`
//! offers `attachments:raw` whenever chat uploads are (revision 50).

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly")]

use aiden_json::{Value, json};
use aiden_remote_server::router::Request;

use crate::support::{App, Options};

/// A real 1x1 PNG, so the store's own checks decide what is accepted.
const PNG_HEX: &str = "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c63f8cfc0f01f000502020150a5f5730000000049454e44ae426082";

fn png() -> Vec<u8> {
    (0..PNG_HEX.len()).step_by(2).map(|i| u8::from_str_radix(&PNG_HEX[i..i + 2], 16).unwrap()).collect()
}

fn raw(path: &str, body: &[u8], content_type: &str, name: Option<&str>) -> Request {
    let mut request = App::authed("POST", path)
        .header("content-type", content_type)
        .header("content-length", &body.len().to_string());
    if let Some(name) = name {
        request = request.header("aiden-attachment-name", name);
    }
    request.raw_body(body.to_vec())
}

const CAFE: &str = "Caf%C3%A9%20photo.png";

async fn app(capabilities: Vec<&'static str>) -> App {
    // TS `acceptsBotCapabilities: true`: a device that reads `serverCapabilities`.
    App::new(Options { capabilities, accepts_bot: true, ..Options::default() }).await
}

#[tokio::test]
async fn attachments_raw_is_offered_with_chat_uploads_and_a_holder_uploads_a_picture_as_raw_bytes() {
    let grants = vec!["server:read", "chat:read", "chat:write"];
    let before = app(grants.clone()).await;
    let server = before.get("/server").await.json().unwrap();
    let offered = server.get("serverCapabilities").and_then(Value::as_array).unwrap();
    assert!(offered.iter().any(|c| c.as_str() == Some("attachments:raw")), "{offered:?}");
    let features = server.get("features").and_then(Value::as_array).cloned().unwrap_or_default();
    assert!(!features.iter().any(|f| f.as_str().is_some_and(|f| f.contains("raw"))), "no feature token is spent on it");
    let path = format!("/chats/{}/attachments", before.chat_id);
    let refused = before.send(raw(&path, &png(), "image/png", Some(CAFE))).await;
    assert_eq!(refused.status, 403, "raw bytes need the opt-in");
    let error = refused.json().unwrap();
    assert_eq!(error.get("error").and_then(|e| e.get("code")).and_then(Value::as_str), Some("capability_denied"));
    let negotiated =
        before.send(App::authed("POST", "/device/capabilities").json(&json!({ "accepts": ["attachments:raw"] }))).await;
    assert_eq!(negotiated.status, 200, "{:?}", negotiated.json());

    let holder = app(vec!["server:read", "chat:read", "chat:write", "attachments:raw"]).await;
    let path = format!("/chats/{}/attachments", holder.chat_id);
    let accepted = holder.send(raw(&path, &png(), "image/png", Some(CAFE))).await;
    assert_eq!(accepted.status, 201, "{:?}", accepted.json());
    let reference = accepted.json().unwrap();
    assert_eq!(reference.get("name").and_then(Value::as_str), Some("Café photo.png"));
    assert_eq!(reference.get("mimeType").and_then(Value::as_str), Some("image/png"));
    assert_eq!(reference.get("kind").and_then(Value::as_str), Some("image"));
    assert_eq!(reference.get("size").and_then(Value::as_i64), Some(png().len() as i64), "the picture's own bytes");
    assert!(aiden_remote_host::attachments::is_attachment_id(reference.get("id").and_then(Value::as_str).unwrap()));

    // The same store checks apply: bytes that are not the declared picture, no name, too large.
    assert_eq!(holder.send(raw(&path, b"not a picture", "image/png", Some(CAFE))).await.status, 400);
    assert_eq!(holder.send(raw(&path, &png(), "image/png", None)).await.status, 400);
    assert_eq!(holder.send(raw(&path, &png(), "image/png", Some("%E0%A4%A"))).await.status, 400, "malformed name");
    let oversized = vec![0u8; 8 * 1024 * 1024 + 1];
    assert_eq!(holder.send(raw(&path, &oversized, "image/png", Some(CAFE))).await.status, 413);
    let no_length = App::authed("POST", &path)
        .header("content-type", "image/png")
        .header("aiden-attachment-name", CAFE)
        .raw_body(png());
    assert_eq!(holder.send(no_length).await.status, 411, "a picture upload needs its exact Content-Length");
    let short = App::authed("POST", &path)
        .header("content-type", "image/png")
        .header("content-length", &(png().len() + 5).to_string())
        .header("aiden-attachment-name", CAFE)
        .raw_body(png());
    assert_eq!(holder.send(short).await.status, 400, "the picture upload ended early");
    let other_type = holder.send(raw(&path, &png(), "image/gif", Some(CAFE))).await;
    assert_eq!(other_type.status, 415, "anything else is still read as the JSON upload");
}
