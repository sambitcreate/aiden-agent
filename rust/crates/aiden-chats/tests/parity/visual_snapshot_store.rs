//! port-of: main/services/visual-snapshot-store.test.ts

use aiden_chats::chat_artifacts::displayed_assistant_image_usage;
use aiden_chats::{AppendMeta, CopyVisibleHistory, NewChat};
use aiden_genui_core::visual_snapshots::VISUAL_SNAPSHOT_ID_PREFIX;
use aiden_json::{Value, json};
use base64::Engine as _;

use crate::support::{Scratch, id, messages, store};

const PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

fn png_size() -> u64 {
    base64::engine::general_purpose::STANDARD.decode(PNG_B64).unwrap().len() as u64
}

fn html_media() -> String {
    format!("html_{}", "1".repeat(43))
}

fn snapshot_id(digit: &str) -> String {
    format!("{VISUAL_SNAPSHOT_ID_PREFIX}{}", digit.repeat(64))
}

fn png(id_str: &str, name: &str) -> Value {
    json!({
        "id": id_str,
        "name": name,
        "mimeType": "image/png",
        "kind": "image",
        "size": png_size() as f64,
        "data": PNG_B64
    })
}

fn chat_with_visuals(extra_attachments: Vec<Value>) -> (Scratch, String, String, String) {
    let dir = Scratch::new("aiden-snapshots-");
    let st = store(dir.path());
    let chat = st
        .create(NewChat {
            title: Some("Snapshots".into()),
            workspace_id: Some("w".into()),
            provider_id: Some("p".into()),
            model: Some("m".into()),
            ..Default::default()
        })
        .unwrap();
    let chat_id = id(&chat);
    st.append_message(&chat_id, &json!({ "role": "user", "content": "Draw it" }), AppendMeta::default()).unwrap();
    let mut msg = json!({
        "role": "assistant",
        "content": "Here",
        "htmlArtifacts": [{ "version": 1, "kind": "html", "id": "a-1", "title": "Chart", "mimeType": "text/html", "size": 1, "mediaId": html_media() }],
        "uiVisuals": [{
            "version": 1, "kind": "ui", "id": "ui-1", "title": "Board", "catalogVersion": 1,
            "tree": { "t": "Visual", "k": "0" }, "fallbackText": "Board"
        }]
    });
    if !extra_attachments.is_empty() {
        msg.as_object_mut().unwrap().insert("attachments", Value::Array(extra_attachments));
    }
    let with_assistant = st.append_message(&chat_id, &msg, AppendMeta::default()).unwrap();
    let msgs = messages(&with_assistant);
    let user_id = msgs[0].get("id").and_then(Value::as_str).unwrap().to_owned();
    let assistant_id = msgs[1].get("id").and_then(Value::as_str).unwrap().to_owned();
    (dir, chat_id, user_id, assistant_id)
}

/// ts: snapshots attach as reserved images and a newer capture replaces the older one
#[test]
fn snapshots_attach_as_reserved_images_and_a_newer_capture_replaces_the_older_one() {
    let (dir, chat_id, _, assistant_id) = chat_with_visuals(Vec::new());
    let st = store(dir.path());
    let hm = html_media();
    assert!(
        st.add_visual_snapshots(
            &chat_id,
            &assistant_id,
            &[("ui-1", png(&snapshot_id("a"), "Board.png")), (hm.as_str(), png(&snapshot_id("b"), "Chart.png"))]
        )
        .unwrap()
    );
    assert!(
        st.add_visual_snapshots(&chat_id, &assistant_id, &[("ui-1", png(&snapshot_id("c"), "Board.png"))]).unwrap()
    );

    let reread = store(dir.path()).get(&chat_id).unwrap().unwrap();
    let message = &messages(&reread)[1];
    let mut att_ids: Vec<&str> = message
        .get("attachments")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|a| a.get("id").and_then(Value::as_str))
        .collect();
    att_ids.sort();
    assert_eq!(att_ids, vec![snapshot_id("b").as_str(), snapshot_id("c").as_str()]);
    assert_eq!(
        message.get("visualSnapshots"),
        Some(&json!([
            { "visualId": hm, "attachmentId": snapshot_id("b") },
            { "visualId": "ui-1", "attachmentId": snapshot_id("c") }
        ]))
    );
    assert_eq!(displayed_assistant_image_usage(std::slice::from_ref(message)), (0, 0, 0));
}

/// ts: snapshots are refused for unknown visuals, user messages, and unreserved ids
#[test]
fn snapshots_are_refused_for_unknown_visuals_user_messages_and_unreserved_ids() {
    let (dir, chat_id, user_id, assistant_id) = chat_with_visuals(Vec::new());
    let st = store(dir.path());
    assert!(
        !st.add_visual_snapshots(&chat_id, &assistant_id, &[("ui-ghost", png(&snapshot_id("a"), "Board.png"))])
            .unwrap()
    );
    assert!(!st.add_visual_snapshots(&chat_id, &user_id, &[("ui-1", png(&snapshot_id("a"), "Board.png"))]).unwrap());
    assert!(!st.add_visual_snapshots(&chat_id, &assistant_id, &[("ui-1", png("plain-id", "Board.png"))]).unwrap());
    assert!(
        !st.add_visual_snapshots("missing", &assistant_id, &[("ui-1", png(&snapshot_id("a"), "Board.png"))]).unwrap()
    );
}

/// ts: a message already holding twenty attachments gets no snapshot
#[test]
fn a_message_already_holding_twenty_attachments_gets_no_snapshot() {
    let full: Vec<Value> = (0..20).map(|i| png(&format!("image-{i}"), &format!("{i}.png"))).collect();
    let (dir, chat_id, _, assistant_id) = chat_with_visuals(full);
    let st = store(dir.path());
    assert!(
        !st.add_visual_snapshots(&chat_id, &assistant_id, &[("ui-1", png(&snapshot_id("a"), "Board.png"))]).unwrap()
    );
}

/// ts: copies keep each snapshot pointing at the copied visual
#[test]
fn copies_keep_each_snapshot_pointing_at_the_copied_visual() {
    let (dir, chat_id, _, assistant_id) = chat_with_visuals(Vec::new());
    let st = store(dir.path());
    let hm = html_media();
    st.add_visual_snapshots(
        &chat_id,
        &assistant_id,
        &[("ui-1", png(&snapshot_id("a"), "Board.png")), (hm.as_str(), png(&snapshot_id("b"), "Chart.png"))],
    )
    .unwrap();
    let clone =
        st.copy_visible_history_with(CopyVisibleHistory { source_chat_id: &chat_id, ..Default::default() }).unwrap();
    let copied = &messages(&clone)[1];
    let copied_media = copied
        .get("htmlArtifacts")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|a| a.get("mediaId"))
        .and_then(Value::as_str)
        .unwrap();
    assert_ne!(copied_media, hm);
    assert_eq!(
        copied.get("visualSnapshots"),
        Some(&json!([
            { "visualId": "ui-1", "attachmentId": snapshot_id("a") },
            { "visualId": copied_media, "attachmentId": snapshot_id("b") }
        ]))
    );
    let mut att_ids: Vec<&str> = copied
        .get("attachments")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|a| a.get("id").and_then(Value::as_str))
        .collect();
    att_ids.sort();
    assert_eq!(att_ids, vec![snapshot_id("a").as_str(), snapshot_id("b").as_str()]);
}
