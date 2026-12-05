//! port-of: renderer/shared/chat-row-state.test.ts

use aiden_json::{Value, json};
use aiden_shared::chat_row_state::{
    ChatReadMarkersSnapshot, ChatRowState, ChatRowStateSignals, chat_row_state, is_chat_row_state, is_chat_unread,
    parse_chat_read_markers_snapshot,
};
use aiden_testkit::assert_json_eq;

fn signals(active: bool, needs_approval: bool, needs_input: bool) -> ChatRowStateSignals {
    ChatRowStateSignals { active, needs_approval, needs_input }
}

fn markers(baseline_at: f64, read_through: &[(&str, f64)]) -> ChatReadMarkersSnapshot {
    ChatReadMarkersSnapshot {
        revision: 0.0,
        baseline_at,
        read_through: read_through.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect(),
        read_through_sequence: None,
    }
}

/// ts: a blocking prompt outranks work even when the activity signal lags
#[test]
fn a_blocking_prompt_outranks_work_even_when_the_activity_signal_lags() {
    assert_eq!(chat_row_state(signals(true, true, true)), ChatRowState::NeedsApproval);
    assert_eq!(chat_row_state(signals(false, false, true)), ChatRowState::NeedsInput);
    assert_eq!(chat_row_state(signals(true, false, false)), ChatRowState::Working);
    assert_eq!(chat_row_state(signals(false, false, false)), ChatRowState::Idle);
    assert!(is_chat_row_state(&Value::from("working")));
    assert!(!is_chat_row_state(&Value::from("active")));
}

/// ts: unread requires assistant output newer than both the baseline and the last view
#[test]
fn unread_requires_assistant_output_newer_than_both_the_baseline_and_the_last_view() {
    let m = markers(100.0, &[("seen", 300.0)]);
    assert!(!is_chat_unread(Some(50.0), Some(&m), "fresh", None));
    assert!(is_chat_unread(Some(150.0), Some(&m), "fresh", None));
    assert!(!is_chat_unread(Some(300.0), Some(&m), "seen", None));
    assert!(is_chat_unread(Some(301.0), Some(&m), "seen", None));
    assert!(!is_chat_unread(None, Some(&m), "fresh", None));
    assert!(!is_chat_unread(Some(500.0), None, "fresh", None));
}

/// ts: read marker snapshots reject unsafe keys and malformed timestamps
#[test]
fn read_marker_snapshots_reject_unsafe_keys_and_malformed_timestamps() {
    let parsed = parse_chat_read_markers_snapshot(&json!({"revision": 2, "baselineAt": 5, "readThrough": {"a": 9}}));
    assert_json_eq(&parsed.unwrap().to_value(), &json!({"revision": 2, "baselineAt": 5, "readThrough": {"a": 9}}));
    for value in [
        Value::Null,
        json!({"revision": 1, "baselineAt": 5, "readThrough": []}),
        json!({"revision": 1, "baselineAt": -5, "readThrough": {}}),
        json!({"revision": 1, "baselineAt": 5, "readThrough": {"../a": 9}}),
        json!({"revision": 1, "baselineAt": 5, "readThrough": {"a": "9"}}),
    ] {
        assert_eq!(parse_chat_read_markers_snapshot(&value), None, "{value:?}");
    }
}

/// ts: snapshot message sequence survives parsing and rejects orphan or invalid positions
#[test]
fn snapshot_message_sequence_survives_parsing_and_rejects_orphan_or_invalid_positions() {
    let snapshot = json!({"revision": 1, "baselineAt": 1, "readThrough": {"a": 10}, "readThroughSequence": {"a": 2}});
    let parsed = parse_chat_read_markers_snapshot(&snapshot).unwrap();
    assert_json_eq(&parsed.to_value(), &snapshot);
    assert!(is_chat_unread(Some(10.0), Some(&parsed), "a", Some(3.0)));
    assert!(!is_chat_unread(Some(10.0), Some(&parsed), "a", Some(2.0)));
    for sequence in [json!({"a": -1}), json!({"missing": 2}), json!([]), Value::Null] {
        let mut value = snapshot.clone();
        value.as_object_mut().unwrap().insert("readThroughSequence", sequence);
        assert_eq!(parse_chat_read_markers_snapshot(&value), None);
    }
}
