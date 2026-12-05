//! port-of: main/services/chat-read-markers.test.ts

use std::sync::{Arc, Mutex};

use aiden_chats::{ChatReadMarkerStore, UnreadProbe, chat_read_through_at};
use aiden_core::{Clock, FakeClock};
use aiden_json::json;
use aiden_shared::chat_row_state::ChatReadMarkersSnapshot;

use crate::support::Scratch;

fn clock(now: i64) -> Option<Arc<dyn Clock>> {
    Some(Arc::new(FakeClock::new(now)))
}

fn probe(id: &str, at: Option<f64>, sequence: Option<f64>) -> UnreadProbe<'_> {
    UnreadProbe { id, last_assistant_at: at, last_assistant_sequence: sequence }
}

/// ts: history that predates read tracking never lights up as unread
#[test]
fn history_that_predates_read_tracking_never_lights_up_as_unread() {
    let root = Scratch::new("aiden-read-markers-");
    let store = ChatReadMarkerStore::new(root.path(), clock(1_000), None);
    assert!(!store.is_unread(probe("old", Some(900.0), None)).unwrap());
    assert!(!store.is_unread(probe("legacy", None, None)).unwrap());
    assert!(store.is_unread(probe("new", Some(1_001.0), None)).unwrap());

    // The baseline is durable: a later process must not move it forward.
    let reopened = ChatReadMarkerStore::new(root.path(), clock(5_000), None);
    assert_eq!(reopened.snapshot().unwrap().baseline_at, 1_000.0);
    assert!(reopened.is_unread(probe("new", Some(1_001.0), None)).unwrap());
}

/// ts: viewing clears unread until newer assistant output arrives
#[test]
fn viewing_clears_unread_until_newer_assistant_output_arrives() {
    let root = Scratch::new("aiden-read-markers-");
    let published: Arc<Mutex<Vec<ChatReadMarkersSnapshot>>> = Arc::default();
    let sink = published.clone();
    let store = ChatReadMarkerStore::new(
        root.path(),
        clock(100),
        Some(Arc::new(move |s| sink.lock().unwrap().push(s.clone()))),
    );

    assert!(store.mark_read("chat-a", 500.0, None).unwrap());
    assert!(!store.is_unread(probe("chat-a", Some(500.0), None)).unwrap());
    assert!(store.is_unread(probe("chat-a", Some(501.0), None)).unwrap());

    // A slower surface reporting an older view is a no-op, not a regression.
    assert!(!store.mark_read("chat-a", 300.0, None).unwrap());
    assert_eq!(store.snapshot().unwrap().read_through("chat-a"), Some(500.0));
    assert_eq!(published.lock().unwrap().len(), 1);
    assert_eq!(published.lock().unwrap()[0].read_through("chat-a"), Some(500.0));

    let persisted = ChatReadMarkerStore::new(root.path(), None, None);
    assert!(!persisted.is_unread(probe("chat-a", Some(500.0), None)).unwrap());
}

/// ts: unsafe chat ids and timestamps are refused and removal forgets a chat
#[test]
fn unsafe_chat_ids_and_timestamps_are_refused_and_removal_forgets_a_chat() {
    let root = Scratch::new("aiden-read-markers-");
    let store = ChatReadMarkerStore::new(root.path(), clock(10), None);
    assert!(!store.mark_read("../escape", 20.0, None).unwrap());
    assert!(!store.mark_read("chat-a", -1.0, None).unwrap());
    assert!(!store.mark_read("chat-a", 1.5, None).unwrap());
    assert!(store.snapshot().unwrap().read_through.is_empty());

    store.mark_read("chat-a", 20.0, None).unwrap();
    store.remove("chat-a").unwrap();
    assert!(store.snapshot().unwrap().read_through.is_empty());
}

/// ts: a corrupt marker file falls back to a fresh baseline instead of failing
#[test]
fn a_corrupt_marker_file_falls_back_to_a_fresh_baseline_instead_of_failing() {
    let root = Scratch::new("aiden-read-markers-");
    root.write("chat-read-markers.json", "{not json");
    let store = ChatReadMarkerStore::new(root.path(), clock(42), None);
    let snapshot = store.snapshot().unwrap();
    assert_eq!(snapshot.baseline_at, 42.0);
    assert!(snapshot.read_through.is_empty());
}

/// ts: read-through resolves to the viewed message and never past it
#[test]
fn read_through_resolves_to_the_viewed_message_and_never_past_it() {
    let messages = [
        json!({ "id": "u1", "role": "user", "content": "hi", "createdAt": 10 }),
        json!({ "id": "a1", "role": "assistant", "content": "hello", "createdAt": 20 }),
        json!({ "id": "s1", "role": "system", "content": "note", "createdAt": 99 }),
        json!({ "id": "a2", "role": "assistant", "content": "more", "createdAt": 30 }),
    ];
    assert_eq!(chat_read_through_at(&messages, Some("a1")), Some(20.0));
    assert_eq!(chat_read_through_at(&messages, None), Some(30.0));
    assert_eq!(chat_read_through_at(&messages, Some("missing")), None);
    assert_eq!(chat_read_through_at(&messages, Some("s1")), None);
    assert_eq!(chat_read_through_at(&[], None), None);
}

/// ts: equal-timestamp output uses message order and stale views cannot regress it
#[test]
fn equal_timestamp_output_uses_message_order_and_stale_views_cannot_regress_it() {
    let root = Scratch::new("aiden-read-markers-");
    let store = ChatReadMarkerStore::new(root.path(), clock(100), None);
    store.mark_read("chat-a", 500.0, Some(1.0)).unwrap();
    assert!(store.is_unread(probe("chat-a", Some(500.0), Some(2.0))).unwrap());
    store.mark_read("chat-a", 500.0, Some(2.0)).unwrap();
    assert!(!store.mark_read("chat-a", 500.0, Some(1.0)).unwrap());
    let reopened = ChatReadMarkerStore::new(root.path(), None, None);
    assert!(!reopened.is_unread(probe("chat-a", Some(500.0), Some(2.0))).unwrap());
    assert!(reopened.is_unread(probe("chat-a", Some(500.0), Some(3.0))).unwrap());
}
