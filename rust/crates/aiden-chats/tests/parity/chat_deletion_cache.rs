//! port-of: renderer/lib/chat-deletion-cache.test.ts

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use aiden_chats::chat_cache::{ChatCache, DeletedChats};

#[derive(Default)]
struct FakeCache {
    chats: RefCell<BTreeMap<String, Vec<String>>>,
    cancelled: RefCell<BTreeSet<String>>,
    discarded: RefCell<BTreeSet<String>>,
    /// A read that started before a deletion and lands after it.
    late_read: RefCell<Option<String>>,
}

impl ChatCache for FakeCache {
    fn cancel_chat_read(&self, chat_id: &str) {
        self.cancelled.borrow_mut().insert(chat_id.to_owned());
    }
    fn remove_chat(&self, chat_id: &str) {
        self.chats.borrow_mut().remove(chat_id);
    }
    fn discard_chat_state(&self, chat_id: &str) {
        self.discarded.borrow_mut().insert(chat_id.to_owned());
    }
}

/// ts: successful deletion removes the exact transcript and tombstones late terminal delivery
#[test]
fn successful_deletion_removes_the_exact_transcript_and_tombstones_late_terminal_delivery() {
    let cache = FakeCache::default();
    cache.chats.borrow_mut().insert("deleted-chat".into(), vec!["stale".into()]);
    cache.chats.borrow_mut().insert("retained-chat".into(), vec!["keep".into()]);
    let deleted = DeletedChats::new();

    deleted.remove_deleted_chat_from_cache(&cache, "deleted-chat");

    assert!(cache.chats.borrow().get("deleted-chat").is_none());
    assert_eq!(cache.chats.borrow().get("retained-chat"), Some(&vec!["keep".to_owned()]));
    assert!(cache.discarded.borrow().contains("deleted-chat"), "the chat's queue/draft/design state goes with it");
    assert!(cache.cancelled.borrow().contains("deleted-chat"));
    assert!(deleted.is_deleted("deleted-chat"));
    assert!(!deleted.is_deleted("retained-chat"));

    // A queued terminal delivery checks the tombstone before reinstalling the chat.
    let queued_terminal = "deleted-chat";
    if !deleted.is_deleted(queued_terminal) {
        cache.chats.borrow_mut().insert(queued_terminal.into(), vec!["late assistant".into()]);
    }
    assert!(cache.chats.borrow().get("deleted-chat").is_none());
}

/// ts: deletion cancellation prevents an older in-flight read from reinstalling the chat
#[test]
fn deletion_cancellation_prevents_an_older_in_flight_read_from_reinstalling_the_chat() {
    let cache = FakeCache::default();
    *cache.late_read.borrow_mut() = Some("in-flight-chat".into());
    let deleted = DeletedChats::new();

    deleted.remove_deleted_chat_from_cache(&cache, "in-flight-chat");

    // The read resolves after the deletion; its cancelled ticket keeps it from writing.
    let landed = cache.late_read.borrow_mut().take();
    if let Some(chat_id) = landed
        && !deleted.is_deleted(&chat_id)
    {
        cache.chats.borrow_mut().insert(chat_id, vec!["reinstalled".into()]);
    }
    assert!(cache.chats.borrow().get("in-flight-chat").is_none());
    assert!(cache.cancelled.borrow().contains("in-flight-chat"));
}
