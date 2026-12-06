//! port-of: renderer/components/message-attachments-snapshots.test.tsx

use aiden_feature_transcript::attachments::{VISUAL_SNAPSHOT_ID_PREFIX, attachments_shown_with_visuals};
use aiden_feature_transcript::fakes::solid_image;
use serde_json::{Value, json};

use crate::support::{host, mount};

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

fn image(id: &str, name: &str) -> Value {
    json!({ "id": id, "name": name, "mimeType": "image/png", "kind": "image", "size": 70, "data": PNG })
}

/// The `img` elements an assistant reply with `message` shows, by label.
fn images(message: Value) -> Vec<String> {
    let mut h = host(json!([{ "id": "user-1", "role": "user", "content": "Draw", "createdAt": 1 }, message]));
    let ids: Vec<String> = h.snapshot.messages[1].attachments.iter().flatten().map(|a| a.id.clone()).collect();
    for id in ids {
        h.images.insert(id, Some(solid_image(4, 4)));
    }
    let h = mount(h);
    h.all_by_role("image").into_iter().filter_map(|n| n.info.label).collect()
}

/// ts: the desktop never shows a visual's snapshot as a second image
#[test]
fn a_visuals_snapshot_never_shows_as_a_second_image() {
    let snapshot = image(&format!("{VISUAL_SNAPSHOT_ID_PREFIX}{}", "a".repeat(64)), "Board.png");
    let reply = |attachments: Vec<Value>| {
        json!({ "id": "a1", "role": "assistant", "content": "", "createdAt": 2, "attachments": attachments,
                "uiVisuals": [{ "id": "ui-1" }],
                "visualSnapshots": [{ "visualId": "ui-1", "attachmentId": snapshot["id"] }] })
    };
    assert!(images(reply(vec![snapshot.clone()])).is_empty());
    let shown = images(reply(vec![snapshot.clone(), image("photo-1", "Photo.png")]));
    assert_eq!(shown, ["Photo.png"]);
    let message: aiden_protocol::ChatMessage = serde_json::from_value(reply(vec![snapshot.clone()])).expect("message");
    assert!(attachments_shown_with_visuals(&message).is_empty());
}

/// ts: a paired computer's visual shows as its snapshot image here
#[test]
fn a_paired_computers_visual_shows_as_its_snapshot() {
    let snapshot = image(&format!("{VISUAL_SNAPSHOT_ID_PREFIX}{}", "b".repeat(64)), "Board.png");
    let shown =
        images(json!({ "id": "a1", "role": "assistant", "content": "", "createdAt": 2, "attachments": [snapshot] }));
    assert_eq!(shown.len(), 1);
}
