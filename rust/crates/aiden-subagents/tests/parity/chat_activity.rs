//! port-of: renderer/lib/chat-activity.test.ts

use std::collections::HashSet;

use aiden_json::{Value, json};
use aiden_shared::chat_activity::{
    ChatActivitySnapshot, ChatActivityState, apply_chat_activity_snapshot, chat_row_state_for,
};
use aiden_shared::chat_row_state::{ChatReadMarkersSnapshot, ChatRowState, apply_chat_read_markers_snapshot};
use aiden_subagents::chat_activity::parse_chat_activity_snapshot;

fn active(revision: u64, ids: &[&str]) -> ChatActivitySnapshot {
    ChatActivitySnapshot {
        revision,
        active_chat_ids: ids.iter().map(|id| (*id).to_owned()).collect(),
        ..Default::default()
    }
}

fn parse(value: Value) -> Option<ChatActivitySnapshot> {
    parse_chat_activity_snapshot(&value, None)
}

/// ts: chat activity snapshots are validated and deduplicated without dropping active chats
#[test]
fn chat_activity_snapshots_are_validated_and_deduplicated_without_dropping_active_chats() {
    let parsed = parse(json!({ "revision": 4, "activeChatIds": ["chat-a", "chat-a", "chat-b"] }));
    assert_eq!(parsed, Some(active(4, &["chat-a", "chat-b"])));

    for value in [
        Value::Null,
        json!({}),
        json!({ "revision": -1, "activeChatIds": [] }),
        json!({ "revision": 1.5, "activeChatIds": [] }),
        json!({ "revision": 1, "activeChatIds": ["/private/chat"] }),
    ] {
        assert_eq!(parse(value.clone()), None, "{value:?}");
    }

    let ids: Vec<String> = (0..257).map(|index| format!("chat-{index}")).collect();
    let listed: Vec<Value> = ids.iter().map(|id| Value::from(id.as_str())).collect();
    let parsed = parse(json!({ "revision": 5, "activeChatIds": listed })).expect("parsed");
    assert_eq!(parsed.active_chat_ids, ids);
}

/// ts: activity recognizes only independently listed chat UUIDs when the privacy filter refuses an id
#[test]
fn activity_recognizes_only_independently_listed_chat_uuids_when_the_privacy_filter_refuses_an_id() {
    let saved = "d2492706-6417-42f1-974d-0c12a2fad0b4";
    let private = "550e8400-e29b-41d4-a716-2f612f622f63";
    let known: HashSet<String> = [saved, "/private/path"].map(str::to_owned).into();
    let activity = |key: &str, ids: &[&str]| {
        let mut value = json!({ "revision": 4 });
        let object = value.as_object_mut().expect("object");
        for each in ["activeChatIds", "approvalChatIds", "inputChatIds"] {
            let ids = if each == key { ids } else { &[saved][..] };
            object.insert(each, Value::from(ids.iter().map(|id| Value::from(*id)).collect::<Vec<_>>()));
        }
        value
    };
    let expected = ChatActivitySnapshot {
        approval_chat_ids: vec![saved.to_owned()],
        input_chat_ids: vec![saved.to_owned()],
        ..active(4, &[saved])
    };
    assert_eq!(parse(activity("", &[])), None);
    assert_eq!(parse_chat_activity_snapshot(&activity("", &[]), Some(&known)), Some(expected.clone()));
    for key in ["activeChatIds", "approvalChatIds", "inputChatIds"] {
        assert_eq!(parse_chat_activity_snapshot(&activity(key, &["/private/path"]), Some(&known)), None);
        let parsed = parse_chat_activity_snapshot(&activity(key, &[saved, private]), Some(&known));
        assert_eq!(parsed, Some(expected.clone()), "{key}");
    }
}

/// ts: late activity snapshots cannot overwrite newer sidebar state
#[test]
fn late_activity_snapshots_cannot_overwrite_newer_sidebar_state() {
    let mut state = ChatActivityState::default();
    assert!(apply_chat_activity_snapshot(&mut state, active(3, &["chat-new"])));
    let newer = state.clone();
    assert!(!apply_chat_activity_snapshot(&mut state, active(2, &["chat-old"])));
    assert_eq!(state, newer);
    assert_eq!(state.active_chat_ids, HashSet::from(["chat-new".to_owned()]));

    assert!(apply_chat_activity_snapshot(&mut state, active(4, &[])));
    assert!(state.active_chat_ids.is_empty());
}

/// ts: attention snapshots drive row state with approval ahead of input and work
#[test]
fn attention_snapshots_drive_row_state_with_approval_ahead_of_input_and_work() {
    let snapshot = parse(json!({
        "revision": 7,
        "activeChatIds": ["both", "asking", "busy"],
        "approvalChatIds": ["both", "both"],
        "inputChatIds": ["both", "asking"],
    }))
    .expect("parsed");
    assert_eq!(snapshot.approval_chat_ids, ["both"]);
    let mut state = ChatActivityState::default();
    apply_chat_activity_snapshot(&mut state, snapshot);
    assert_eq!(chat_row_state_for(&state, "both", false), ChatRowState::NeedsApproval);
    assert_eq!(chat_row_state_for(&state, "asking", false), ChatRowState::NeedsInput);
    assert_eq!(chat_row_state_for(&state, "busy", false), ChatRowState::Working);
    assert_eq!(chat_row_state_for(&state, "quiet", false), ChatRowState::Idle);
    assert_eq!(chat_row_state_for(&state, "quiet", true), ChatRowState::Working);

    apply_chat_activity_snapshot(&mut state, active(8, &["both"]));
    assert_eq!(chat_row_state_for(&state, "both", false), ChatRowState::Working);
    assert_eq!(chat_row_state_for(&state, "asking", false), ChatRowState::Idle);
}

/// ts: activity snapshots with malformed attention ids are rejected whole
#[test]
fn activity_snapshots_with_malformed_attention_ids_are_rejected_whole() {
    assert_eq!(parse(json!({ "revision": 1, "activeChatIds": [], "approvalChatIds": ["../x"] })), None);
    assert_eq!(parse(json!({ "revision": 1, "activeChatIds": [], "inputChatIds": "chat-a" })), None);
    assert_eq!(parse(json!({ "revision": 1, "activeChatIds": [], "inputChatIds": [] })), Some(active(1, &[])));
}

/// ts: a late read-marker snapshot cannot resurrect an unread dot
#[test]
fn a_late_read_marker_snapshot_cannot_resurrect_an_unread_dot() {
    let markers = |revision: f64, read_through: Vec<(String, f64)>| ChatReadMarkersSnapshot {
        revision,
        baseline_at: 10.0,
        read_through,
        read_through_sequence: None,
    };
    let newer = markers(5.0, vec![("a".to_owned(), 200.0)]);
    let older = markers(4.0, Vec::new());
    assert_eq!(apply_chat_read_markers_snapshot(Some(newer.clone()), older.clone()), newer);
    assert_eq!(apply_chat_read_markers_snapshot(None, older.clone()), older);
}
