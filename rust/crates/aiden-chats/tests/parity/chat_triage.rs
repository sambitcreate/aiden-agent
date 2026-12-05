//! port-of: main/services/chat-triage.test.ts

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_chats::triage::MAX_CHAT_TRIAGE_ENTRIES;
use aiden_chats::{ChatTriageStore, TriageEntry, TriagePatch, TriageResult, TriageSnapshot};
use aiden_core::{Clock, FakeClock};
use aiden_json::{Object, Value, json};

use crate::support::Scratch;

fn fixed(now: i64) -> Option<Arc<dyn Clock>> {
    Some(Arc::new(FakeClock::new(now)))
}

fn pin() -> TriagePatch {
    TriagePatch { pinned: Some(true), ..Default::default() }
}

fn done(value: bool) -> TriagePatch {
    TriagePatch { done: Some(value), ..Default::default() }
}

fn snooze(until: f64) -> TriagePatch {
    TriagePatch { snooze_until: Some(Some(until)), ..Default::default() }
}

fn entry_of(snapshot: &TriageSnapshot, id: &str) -> Option<TriageEntry> {
    snapshot.chats.iter().find(|(chat, _)| chat == id).map(|(_, e)| e.clone())
}

/// ts: pin, done and snooze are independent fields that persist across restarts
#[test]
fn pin_done_and_snooze_are_independent_fields_that_persist_across_restarts() {
    let root = Scratch::new("aiden-chat-triage-");
    let clock = Arc::new(FakeClock::new(1_000));
    let published: Arc<Mutex<Vec<TriageSnapshot>>> = Arc::default();
    let sink = published.clone();
    let store = ChatTriageStore::new(
        root.path(),
        Some(clock.clone()),
        Some(Arc::new(move |s| sink.lock().unwrap().push(s.clone()))),
    );

    assert!(matches!(store.set("chat-a", &pin(), None).unwrap(), TriageResult::Ok(_)));
    clock.set_now_ms(2_000);
    store.set("chat-a", &done(true), None).unwrap();
    clock.set_now_ms(3_000);
    store.set("chat-a", &snooze(10_000.0), None).unwrap();

    let entry = store.get("chat-a").unwrap();
    let expected = TriageEntry {
        revision: 3.0,
        updated_at: 3_000.0,
        pinned_at: Some(1_000.0),
        done_at: Some(2_000.0),
        snoozed_until: Some(10_000.0),
    };
    assert_eq!(entry, Some(expected));
    let published = published.lock().unwrap().clone();
    assert_eq!(published.len(), 3);
    assert!(published[2].revision > published[0].revision);

    // Pinning again keeps the original pin time, so the shelf order is stable.
    clock.set_now_ms(4_000);
    store.set("chat-a", &pin(), None).unwrap();
    assert_eq!(store.get("chat-a").unwrap().unwrap().pinned_at, Some(1_000.0));

    let reopened = ChatTriageStore::new(root.path(), None, None);
    assert_eq!(reopened.get("chat-a").unwrap().unwrap().done_at, Some(2_000.0));
    assert_eq!(reopened.get("chat-a").unwrap().unwrap().revision, 4.0);
}

/// ts: ifRevision only lands when nothing else changed the chat
#[test]
fn if_revision_only_lands_when_nothing_else_changed_the_chat() {
    let root = Scratch::new("aiden-chat-triage-");
    let store = ChatTriageStore::new(root.path(), fixed(50), None);

    // A chat with no triage reads as revision 0.
    let TriageResult::Ok(first) = store.set("chat-a", &done(true), Some(0.0)).unwrap() else { panic!("refused") };
    assert_eq!(first.revision, 1.0);

    // Another surface pins it meanwhile, so an Undo built on revision 1 is refused.
    store.set("chat-a", &pin(), None).unwrap();
    let undo = store.set("chat-a", &done(false), Some(1.0)).unwrap();
    let TriageResult::RevisionConflict { entry, current_revision } = undo else { panic!("expected a conflict") };
    assert_eq!(entry.map(|e| e.revision), Some(2.0));
    assert_eq!(current_revision, 2.0);
    assert_eq!(store.get("chat-a").unwrap().unwrap().done_at, Some(50.0));

    assert!(matches!(store.set("chat-a", &done(false), Some(2.0)).unwrap(), TriageResult::Ok(_)));
    assert_eq!(store.get("chat-a").unwrap().unwrap().done_at, None);
}

/// ts: bad ids, empty patches and out-of-range snoozes are refused
#[test]
fn bad_ids_empty_patches_and_out_of_range_snoozes_are_refused() {
    let root = Scratch::new("aiden-chat-triage-");
    let store = ChatTriageStore::new(root.path(), fixed(1_000), None);
    assert_eq!(store.set("../escape", &done(true), None).unwrap(), TriageResult::Invalid);
    assert_eq!(store.set("chat-a", &TriagePatch::default(), None).unwrap(), TriageResult::Invalid);
    assert_eq!(store.set("chat-a", &snooze(1_000.0 + 367.0 * 86_400_000.0), None).unwrap(), TriageResult::Invalid);
    assert_eq!(store.set("chat-a", &snooze(1.5), None).unwrap(), TriageResult::Invalid);
    assert!(store.snapshot().unwrap().chats.is_empty());

    // A snooze already in the past simply clears the snooze.
    store.set("chat-a", &snooze(5_000.0), None).unwrap();
    store.set("chat-a", &snooze(500.0), None).unwrap();
    assert_eq!(store.get("chat-a").unwrap().unwrap().snoozed_until, None);
}

/// ts: a corrupt or foreign file loads as empty and bad entries are dropped
#[test]
fn a_corrupt_or_foreign_file_loads_as_empty_and_bad_entries_are_dropped() {
    let root = Scratch::new("aiden-chat-triage-");
    root.write(
        "chat-triage.json",
        &aiden_json::to_string(&json!({
            "version": 1,
            "chats": { "good": { "revision": 2, "updatedAt": 10, "doneAt": 9 }, "../bad": { "revision": 1, "updatedAt": 1 },
                       "zero": { "revision": 0, "updatedAt": 1 }, "junk": "nope" }
        })),
    );
    let store = ChatTriageStore::new(root.path(), None, None);
    let ids: Vec<_> = store.snapshot().unwrap().chats.into_iter().map(|(id, _)| id).collect();
    assert_eq!(ids, ["good"]);

    let other = Scratch::new("aiden-chat-triage-");
    other.write("chat-triage.json", "{not json");
    let corrupt = ChatTriageStore::new(other.path(), fixed(5), None);
    assert!(corrupt.snapshot().unwrap().chats.is_empty());
    assert!(matches!(corrupt.set("chat-a", &pin(), None).unwrap(), TriageResult::Ok(_)));
}

fn write_chats(root: &Scratch, chats: Object) {
    root.write("chat-triage.json", &aiden_json::to_string(&json!({ "version": 1, "chats": Value::Object(chats) })));
}

/// ts: the map stays bounded and drops empty entries before set ones
#[test]
fn the_map_stays_bounded_and_drops_empty_entries_before_set_ones() {
    let root = Scratch::new("aiden-chat-triage-");
    let mut chats = Object::new();
    for index in 0..MAX_CHAT_TRIAGE_ENTRIES {
        let entry = if index == 0 {
            json!({ "revision": 1, "updatedAt": 1 })
        } else {
            json!({ "revision": 1, "updatedAt": 1, "doneAt": 1 })
        };
        chats.insert(format!("chat-{index}"), entry);
    }
    write_chats(&root, chats);
    let store = ChatTriageStore::new(root.path(), fixed(100), None);
    store.set("newcomer", &pin(), None).unwrap();
    let after = store.snapshot().unwrap();
    assert_eq!(after.chats.len(), MAX_CHAT_TRIAGE_ENTRIES);
    assert_eq!(entry_of(&after, "newcomer").unwrap().pinned_at, Some(100.0));
    assert_eq!(entry_of(&after, "chat-0"), None);
    assert_eq!(entry_of(&after, "chat-1").unwrap().done_at, Some(1.0));
}

/// ts: a full map drops Done marks and passed snoozes before pins and live snoozes
#[test]
fn a_full_map_drops_done_marks_and_passed_snoozes_before_pins_and_live_snoozes() {
    let root = Scratch::new("aiden-chat-triage-");
    let mut chats = Object::new();
    // Pins and live snoozes are the oldest entries, so recency alone would drop them first.
    chats.insert("pinned-old", json!({ "revision": 1, "updatedAt": 1, "pinnedAt": 1 }));
    chats.insert("snoozed-old", json!({ "revision": 1, "updatedAt": 1, "snoozedUntil": 10_000 }));
    chats.insert("woke-old", json!({ "revision": 1, "updatedAt": 2, "snoozedUntil": 50 }));
    for index in 3..MAX_CHAT_TRIAGE_ENTRIES {
        let at = 10 + index;
        chats.insert(format!("done-{index}"), json!({ "revision": 1, "updatedAt": at, "doneAt": at }));
    }
    write_chats(&root, chats);
    let now = AtomicI64::new(100);
    let store = ChatTriageStore::new(root.path(), fixed(now.load(Ordering::SeqCst)), None);
    store.set("newcomer", &done(true), None).unwrap();
    store.set("another", &done(true), None).unwrap();
    let after = store.snapshot().unwrap();
    assert_eq!(after.chats.len(), MAX_CHAT_TRIAGE_ENTRIES);
    assert_eq!(entry_of(&after, "pinned-old").unwrap().pinned_at, Some(1.0));
    assert_eq!(entry_of(&after, "snoozed-old").unwrap().snoozed_until, Some(10_000.0));
    // The passed snooze and then the oldest Done mark made room.
    assert_eq!(entry_of(&after, "woke-old"), None);
    assert_eq!(entry_of(&after, "done-3"), None);
    assert_eq!(entry_of(&after, "done-4").unwrap().done_at, Some(14.0));
    assert!(entry_of(&after, "newcomer").is_some() && entry_of(&after, "another").is_some());
}

/// ts: remove forgets a deleted chat
#[test]
fn remove_forgets_a_deleted_chat() {
    let root = Scratch::new("aiden-chat-triage-");
    let store = ChatTriageStore::new(root.path(), fixed(1), None);
    store.set("chat-a", &done(true), None).unwrap();
    store.remove("chat-a").unwrap();
    assert_eq!(store.get("chat-a").unwrap(), None);
}
