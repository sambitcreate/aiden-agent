//! port-of: renderer/shared/visual-snapshots.test.ts

use aiden_genui_core::visual_snapshots::{
    VISUAL_SNAPSHOT_ID_PREFIX, VisualSnapshotRefV1, attachments_shown_with_visuals, is_visual_snapshot_attachment_id,
    parse_visual_snapshots, without_visual_snapshots,
};
use aiden_json::{Value, json};

fn snapshot_id() -> String {
    format!("{VISUAL_SNAPSHOT_ID_PREFIX}{}", "a".repeat(64))
}

/// ts: a snapshot is hidden only beside the visual it pictures
#[test]
fn a_snapshot_is_hidden_only_beside_the_visual_it_pictures() {
    let snap = snapshot_id();
    let attachments = vec![snap.clone(), "photo-1".to_owned()];
    let refs_ui = json!([{ "visualId": "ui-1", "attachmentId": snap.as_str() }]);
    let shown = attachments_shown_with_visuals(&attachments, Some(&refs_ui), &["ui-1"], &[], String::as_str);
    assert_eq!(shown, vec![&"photo-1".to_owned()]);

    let single = vec![snap.clone()];
    let refs_html = json!([{ "visualId": "html-1", "attachmentId": snap.as_str() }]);
    let shown_html = attachments_shown_with_visuals(&single, Some(&refs_html), &[], &["html-1"], String::as_str);
    assert!(shown_html.is_empty());

    let paired = attachments_shown_with_visuals(&attachments, None, &[], &[], String::as_str);
    assert_eq!(paired, vec![&snap, &"photo-1".to_owned()]);

    let undrawable = attachments_shown_with_visuals(&single, Some(&refs_ui), &[], &[], String::as_str);
    assert_eq!(undrawable, vec![&snap]);

    let empty: Vec<String> = Vec::new();
    assert!(attachments_shown_with_visuals(&empty, None, &[], &[], String::as_str).is_empty());
}

/// ts: snapshot attachment ids are recognised only by their reserved prefix
#[test]
fn snapshot_attachment_ids_are_recognised_only_by_their_reserved_prefix() {
    let snap = snapshot_id();
    assert!(is_visual_snapshot_attachment_id(&snap));
    for id in ["attachment-1", "visual-snapshot", &format!("x{snap}"), ""] {
        assert!(!is_visual_snapshot_attachment_id(id), "{id}");
    }
}

/// ts: snapshot references parse leniently and only point at reserved attachments
#[test]
fn snapshot_references_parse_leniently_and_only_point_at_reserved_attachments() {
    let snap_a = snapshot_id();
    let snap_b = format!("{VISUAL_SNAPSHOT_ID_PREFIX}{}b", "a".repeat(63));
    let snap_c = format!("{VISUAL_SNAPSHOT_ID_PREFIX}{}c", "a".repeat(63));
    let parsed = parse_visual_snapshots(&json!([
        { "visualId": "ui-1", "attachmentId": snap_a.as_str() },
        { "visualId": "ui-1", "attachmentId": snap_b.as_str() },
        { "visualId": "ui-2", "attachmentId": "attachment-1" },
        { "visualId": "", "attachmentId": snap_a.as_str() },
        { "visualId": "html_x", "attachmentId": snap_c.as_str(), "extra": true }
    ]));
    assert_eq!(
        parsed,
        Some(vec![
            VisualSnapshotRefV1 { visual_id: "ui-1".to_owned(), attachment_id: snap_a },
            VisualSnapshotRefV1 { visual_id: "html_x".to_owned(), attachment_id: snap_c },
        ])
    );
    assert_eq!(parse_visual_snapshots(&Value::from("nope")), None);
    assert_eq!(parse_visual_snapshots(&json!([])), None);
}

/// ts: snapshot attachments are hidden from lists of ordinary attachments
#[test]
fn snapshot_attachments_are_hidden_from_lists_of_ordinary_attachments() {
    let snap = snapshot_id();
    let list = vec!["attachment-1".to_owned(), snap];
    assert_eq!(without_visual_snapshots(&list, String::as_str), vec!["attachment-1".to_owned()]);
    let untouched = vec!["attachment-1".to_owned()];
    assert_eq!(without_visual_snapshots(&untouched, String::as_str), untouched);
}
