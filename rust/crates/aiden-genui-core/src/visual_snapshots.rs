//! Snapshot images of inline visuals (`renderer/shared/visual-snapshots.ts`).

use std::collections::HashSet;

use aiden_json::{Object, Value};
use serde::{Deserialize, Serialize};

/// `VISUAL_SNAPSHOT_ID_PREFIX`.
pub const VISUAL_SNAPSHOT_ID_PREFIX: &str = "visual-snapshot_";
const MAX_SNAPSHOTS: usize = 40;

/// `VisualSnapshotRefV1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisualSnapshotRefV1 {
    /// The HTML artifact's mediaId or the native visual's id.
    pub visual_id: String,
    /// Reserved attachment id.
    pub attachment_id: String,
}

impl VisualSnapshotRefV1 {
    /// Convert to `aiden_json::Value` in TS key order.
    pub fn to_value(&self) -> Value {
        let mut obj = Object::new();
        obj.insert("visualId", self.visual_id.as_str().into());
        obj.insert("attachmentId", self.attachment_id.as_str().into());
        Value::Object(obj)
    }
}

/// `isVisualSnapshotAttachmentId`.
pub fn is_visual_snapshot_attachment_id(id: &str) -> bool {
    let Some(rest) = id.strip_prefix(VISUAL_SNAPSHOT_ID_PREFIX) else {
        return false;
    };
    rest.len() == 64 && rest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_valid_visual_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// `parseVisualSnapshots`: leniently parses snapshot refs, dropping malformed or duplicate entries.
pub fn parse_visual_snapshots(value: &Value) -> Option<Vec<VisualSnapshotRefV1>> {
    let array = value.as_array()?;
    let mut seen = HashSet::new();
    let mut refs = Vec::new();
    for entry in array.iter().take(MAX_SNAPSHOTS) {
        let Some(record) = entry.as_object() else { continue };
        let Some(visual_id) = record.get("visualId").and_then(Value::as_str) else { continue };
        if !is_valid_visual_id(visual_id) {
            continue;
        }
        let Some(attachment_id) = record.get("attachmentId").and_then(Value::as_str) else { continue };
        if !is_visual_snapshot_attachment_id(attachment_id) {
            continue;
        }
        if !seen.insert(visual_id.to_owned()) {
            continue;
        }
        refs.push(VisualSnapshotRefV1 { visual_id: visual_id.to_owned(), attachment_id: attachment_id.to_owned() });
    }
    if refs.is_empty() { None } else { Some(refs) }
}

/// `attachmentsShownWithVisuals`: filters out snapshot attachments whose visual is drawn on this message.
pub fn attachments_shown_with_visuals<'a, T, F>(
    attachments: &'a [T],
    visual_snapshots: Option<&Value>,
    ui_visual_ids: &[&str],
    html_artifact_media_ids: &[&str],
    id_of: F,
) -> Vec<&'a T>
where
    F: Fn(&T) -> &str,
{
    let Some(refs) = visual_snapshots.and_then(parse_visual_snapshots) else {
        return attachments.iter().collect();
    };
    if attachments.is_empty() {
        return Vec::new();
    }
    let mut drawn: HashSet<&str> = HashSet::new();
    for id in ui_visual_ids {
        drawn.insert(*id);
    }
    for id in html_artifact_media_ids {
        drawn.insert(*id);
    }
    let hidden: HashSet<&str> =
        refs.iter().filter(|r| drawn.contains(r.visual_id.as_str())).map(|r| r.attachment_id.as_str()).collect();
    if hidden.is_empty() {
        attachments.iter().collect()
    } else {
        attachments.iter().filter(|a| !hidden.contains(id_of(a))).collect()
    }
}

/// `withoutVisualSnapshots`: returns `None` when unchanged, or `Some(filtered)` when any snapshot was dropped.
pub fn without_visual_snapshots<T, F>(attachments: &[T], id_of: F) -> Vec<T>
where
    T: Clone,
    F: Fn(&T) -> &str,
{
    if attachments.iter().any(|a| is_visual_snapshot_attachment_id(id_of(a))) {
        attachments.iter().filter(|a| !is_visual_snapshot_attachment_id(id_of(a))).cloned().collect()
    } else {
        attachments.to_vec()
    }
}
